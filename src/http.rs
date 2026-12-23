//! HTTP-клиент с паузой перед каждым запросом и повторами.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};

const MAX_ATTEMPTS: u32 = 5;
/// Сколько запросов подряд без ошибок нужно, чтобы сократить паузу.
const CALM_REQUESTS: u32 = 100;

/// Сайт отказал нам самим (403, 429), а не одному запросу: продолжать нельзя.
#[derive(Debug)]
pub struct Blocked(String);

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for Blocked {}

/// Такого документа на сайте нет.
#[derive(Debug)]
pub struct NotFound(String);

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for NotFound {}

pub struct SlowClient {
    http: reqwest::Client,
    pace: Mutex<Pace>,
}

/// Пауза перед каждым запросом, чтобы не нагружать сайт. В режиме подбора она понемногу
/// сокращается, пока сайт отвечает без ошибок: так ищется самая короткая пауза без запрета.
struct Pace {
    pause: Duration,
    adaptive: Option<Adaptive>,
}

struct Adaptive {
    /// Ниже не опускаться: задано или найдено по прежним ошибкам и запретам.
    floor: Duration,
    /// Запросов подряд без ошибок на текущей паузе.
    calm: u32,
    /// Пауза, на которой началась текущая серия ошибок. Повторы ждут всё дольше, но причина —
    /// эта пауза: от неё и считаются граница и запись о запрете.
    trouble_from: Option<Duration>,
    log: PathBuf,
}

impl Pace {
    fn succeeded(&mut self) {
        let Some(a) = &mut self.adaptive else { return };
        a.trouble_from = None;
        a.calm += 1;
        if a.calm < CALM_REQUESTS || self.pause <= a.floor {
            return;
        }
        let shorter = round(self.pause.mul_f64(0.8)).max(a.floor);
        let line = format!(
            "пауза {} -> {} с: {} запросов без ошибок",
            secs(self.pause),
            secs(shorter),
            a.calm
        );
        a.calm = 0;
        self.pause = shorter;
        a.write(&line);
    }

    /// Сайт начал сбоить: возможно, мы слишком часто спрашиваем.
    fn troubled(&mut self, what: &str) {
        let Some(a) = &mut self.adaptive else { return };
        let from = *a.trouble_from.get_or_insert(self.pause);
        a.floor = a.floor.max(round(from.mul_f64(1.25)));
        let longer = (self.pause * 2).max(a.floor);
        let line = format!(
            "пауза {} -> {} с: {what} после {} запросов без ошибок; ниже {} с больше не опускаюсь",
            secs(self.pause),
            secs(longer),
            a.calm,
            secs(a.floor)
        );
        a.calm = 0;
        self.pause = longer;
        a.write(&line);
    }

    fn blocked(&mut self, status: u16) {
        let Some(a) = &mut self.adaptive else { return };
        let from = a.trouble_from.unwrap_or(self.pause);
        let line = format!("{BANNED} {} с: HTTP {status}", secs(from));
        a.write(&line);
    }
}

const BANNED: &str = "запрет при паузе";

impl Adaptive {
    fn write(&self, line: &str) {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M");
        println!("  {line}");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log);
        if let Err(err) = file.and_then(|mut f| writeln!(f, "{now} {line}")) {
            eprintln!("  ! не записал {}: {err}", self.log.display());
        }
    }
}

/// Последний запрет из журнала: «... запрет при паузе 2.6 с: HTTP 403 ...».
fn last_ban(log: &str) -> Option<Duration> {
    log.lines().rev().find_map(|line| {
        let rest = line.split_once(BANNED)?.1;
        let value = rest.split_whitespace().next()?;
        value.parse().ok().map(Duration::from_secs_f64)
    })
}

fn round(d: Duration) -> Duration {
    Duration::from_millis((d.as_millis() as u64).div_ceil(100) * 100)
}

fn secs(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64())
}

impl SlowClient {
    pub fn new(pause: Duration) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("kg-law-sync/0.2 (pet project; slow, polite crawler)")
            .timeout(Duration::from_secs(120))
            // С серверов GitHub сайт обрывал ответы по HTTP/2 (INTERNAL_ERROR). Запросы идут
            // по одному, поэтому HTTP/1.1 ничем не хуже.
            .http1_only()
            .build()
            .context("не удалось создать HTTP-клиент")?;
        let pace = Mutex::new(Pace {
            pause,
            adaptive: None,
        });
        Ok(Self { http, pace })
    }

    /// Режим подбора паузы: от `pause` вниз до `min`, но не ниже полуторной паузы последнего
    /// запрета из журнала `log`.
    pub fn adaptive(pause: Duration, min: Duration, log: PathBuf) -> Result<Self> {
        let client = Self::new(pause)?;
        let ban = std::fs::read_to_string(&log)
            .ok()
            .and_then(|text| last_ban(&text));
        let floor = ban.map_or(min, |ban| min.max(round(ban.mul_f64(1.5))));
        let pause = pause.max(floor);
        println!(
            "Подбор паузы: от {} с, не ниже {} с{}; журнал {}",
            secs(pause),
            secs(floor),
            ban.map_or(String::new(), |ban| format!(
                " (прошлый запрет при {} с)",
                secs(ban)
            )),
            log.display()
        );
        *client.pace.lock().unwrap() = Pace {
            pause,
            adaptive: Some(Adaptive {
                floor,
                calm: 0,
                trouble_from: None,
                log,
            }),
        };
        Ok(client)
    }

    fn pause(&self) -> Duration {
        self.pace.lock().unwrap().pause
    }

    /// GET с повторами на 5xx, 429 и сетевых сбоях. Ожидание растёт: pause, 2*pause, 4*pause...
    pub async fn get_text(&self, url: &str, query: &[(&str, &str)]) -> Result<String> {
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            tokio::time::sleep(self.pause()).await;

            match self.try_get(url, query).await {
                Ok((status, text)) if status.is_success() => {
                    self.pace.lock().unwrap().succeeded();
                    return Ok(text);
                }
                Ok((status, _)) => {
                    let code = status.as_u16();
                    if code == 403 {
                        self.pace.lock().unwrap().blocked(code);
                    } else if status.is_server_error() || code == 429 {
                        self.pace.lock().unwrap().troubled(&format!("HTTP {code}"));
                    }
                    let retryable = status.is_server_error() || code == 429;
                    if !retryable || attempt >= MAX_ATTEMPTS {
                        let text =
                            format!("{url}: HTTP {status} (попытка {attempt}/{MAX_ATTEMPTS})");
                        if matches!(code, 403 | 429) {
                            if code == 429 {
                                self.pace.lock().unwrap().blocked(code);
                            }
                            return Err(Blocked(text).into());
                        }
                        if code == 404 {
                            return Err(NotFound(text).into());
                        }
                        bail!(text);
                    }
                    eprintln!("  {url}: HTTP {status}, повторю ({attempt}/{MAX_ATTEMPTS})");
                }
                Err(err) => {
                    self.pace.lock().unwrap().troubled("ошибка сети");
                    if attempt >= MAX_ATTEMPTS {
                        return Err(err).context(format!("{url}: сеть не отвечает"));
                    }
                    eprintln!("  {url}: ошибка сети: {err}, повторю ({attempt}/{MAX_ATTEMPTS})");
                }
            }

            tokio::time::sleep(self.pause() * 2u32.pow(attempt - 1)).await;
        }
    }

    /// Тело читаем здесь же, чтобы обрыв посреди ответа тоже приводил к повтору.
    async fn try_get(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> reqwest::Result<(reqwest::StatusCode, String)> {
        let response = self.http.get(url).query(query).send().await?;
        let status = response.status();
        Ok((status, response.text().await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pace(pause: f64, floor: f64) -> Pace {
        Pace {
            pause: Duration::from_secs_f64(pause),
            adaptive: Some(Adaptive {
                floor: Duration::from_secs_f64(floor),
                calm: 0,
                trouble_from: None,
                log: std::env::temp_dir().join("kg-law-sync-pace-test.log"),
            }),
        }
    }

    #[test]
    fn shortens_after_calm_requests_down_to_floor() {
        let mut p = pace(10.0, 7.0);
        for _ in 0..CALM_REQUESTS {
            p.succeeded();
        }
        assert_eq!(p.pause, Duration::from_secs(8));
        for _ in 0..CALM_REQUESTS * 3 {
            p.succeeded();
        }
        assert_eq!(p.pause, Duration::from_secs(7));
    }

    #[test]
    fn trouble_doubles_and_raises_floor() {
        let mut p = pace(4.0, 1.0);
        p.troubled("HTTP 503");
        assert_eq!(p.pause, Duration::from_secs(8));
        assert_eq!(p.adaptive.as_ref().unwrap().floor, Duration::from_secs(5));
    }

    #[test]
    fn repeated_trouble_keeps_floor_from_first_pause() {
        let mut p = pace(2.5, 1.0);
        for _ in 0..4 {
            p.troubled("HTTP 429");
        }
        assert_eq!(p.pause, Duration::from_secs(40));
        let a = p.adaptive.as_ref().unwrap();
        assert_eq!(a.floor, Duration::from_secs_f64(3.2));
        assert_eq!(a.trouble_from, Some(Duration::from_secs_f64(2.5)));
    }

    #[test]
    fn reads_last_ban() {
        let log = "2026-12-23 03:00 запрет при паузе 2.6 с: HTTP 403 после 3 запросов на этой паузе\n\
                   2026-12-24 03:00 пауза 8.0 -> 6.4 с: 100 запросов без ошибок\n";
        assert_eq!(last_ban(log), Some(Duration::from_secs_f64(2.6)));
    }
}
