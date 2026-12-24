//! kg-law-sync: законы Кыргызстана из cbd.minjust.gov.kg.

mod api;
mod cleanup;
mod commands;
mod convert;
mod git;
mod guard;
mod history;
mod http;
mod initiators;
mod kenesh;
mod law;
mod parallel;
mod site;
mod store;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::api::CbdClient;
use crate::kenesh::KeneshClient;
use crate::store::Store;

#[derive(Parser)]
#[command(version, about = "Законы Кыргызстана: cbd.minjust.gov.kg -> Markdown")]
struct Cli {
    /// Папка с базой и результатами
    #[arg(long, default_value = "data", global = true)]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Прочитать карту сайта: какие акты и редакции на нём есть
    Catalog {
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
    },
    /// Скачать в базу все редакции акта
    Fetch {
        /// Код акта на сайте, например 3-45
        #[arg(required_unless_present = "all")]
        code: Option<String>,
        /// Скачать все акты из каталога (сначала нужна команда catalog)
        #[arg(long, conflicts_with_all = ["code", "refresh", "list"])]
        all: bool,
        /// Вместе с --all: только акты, код которых начинается так. 3- — кодексы, 4- — законы
        #[arg(long, requires = "all", default_value = "")]
        prefix: String,
        /// Вместе с --all: только акты, у которых в каталоге не меньше стольких редакций
        #[arg(long, requires = "all", default_value_t = 1)]
        min_editions: u32,
        /// Язык: ru или kg
        #[arg(long, default_value = "ru", value_parser = ["ru", "kg"])]
        lang: String,
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
        /// Подбирать паузу: сокращать её, пока сайт отвечает без ошибок (журнал data/pace.log)
        #[arg(long)]
        adaptive: bool,
        /// Вместе с --adaptive: короче не делать, секунд
        #[arg(long, requires = "adaptive", default_value_t = 1.0)]
        min_pause: f64,
        /// Скачать заново и уже имеющиеся редакции, чтобы найти правки задним числом
        #[arg(long)]
        refresh: bool,
        /// Только показать список редакций: один запрос, тексты не скачиваются
        #[arg(long, conflicts_with = "refresh")]
        list: bool,
    },
    /// Превратить скачанные редакции акта (русский текст) в Markdown по статьям
    Convert {
        /// Код акта на сайте, например 3-45
        code: String,
    },
    /// Скачать, кто внёс законы: законопроекты kenesh.kg и голосования 2016–2020 годов
    FetchInitiators {
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
    },
    /// Показать, для каких законов найден инициатор и откуда
    Initiators,
    /// Собрать git-репозиторий законов из скачанных актов (история строится заново)
    Build {
        /// Коды актов; без них — все скачанные
        codes: Vec<String>,
    },
    /// Собрать сайт для GitHub Pages из репозитория законов (`<data>/laws`)
    Site {
        /// Папка сайта; прежнее содержимое удаляется
        #[arg(long, default_value = "data/site")]
        out: PathBuf,
    },
    /// Скачать новое, собрать историю и проверить, можно ли заменить ею опубликованную
    Update {
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
        /// Не останавливаться, если история изменилась подозрительно
        #[arg(long)]
        force: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = Store::open(&cli.data.join("kg-law-sync.db")).await?;
    match cli.command {
        Command::Catalog { pause } => {
            commands::fetch::catalog(&store, &CbdClient::new(Duration::from_secs(pause))?).await
        }
        Command::Fetch {
            code,
            all,
            prefix,
            min_editions,
            lang,
            pause,
            adaptive,
            min_pause,
            refresh,
            list,
        } => {
            let pause = Duration::from_secs(pause);
            let client = if adaptive {
                let log = cli.data.join("pace.log");
                CbdClient::adaptive(pause, Duration::from_secs_f64(min_pause), log)?
            } else {
                CbdClient::new(pause)?
            };
            let Some(code) = code.filter(|_| !all) else {
                return commands::fetch::fetch_all(&store, &client, &lang, &prefix, min_editions)
                    .await;
            };
            if list {
                commands::fetch::list_editions(&store, &client, &code, &lang).await
            } else {
                commands::fetch::fetch(&store, &client, &code, &lang, refresh, false).await
            }
        }
        Command::Convert { code } => {
            commands::convert::convert_act(&store, &code, &cli.data.join("markdown").join(&code))
                .await
        }
        Command::FetchInitiators { pause } => {
            commands::initiators::fetch_initiators(
                &store,
                &KeneshClient::new(Duration::from_secs(pause))?,
            )
            .await
        }
        Command::Initiators => commands::initiators::print_initiators(&store).await,
        Command::Build { codes } => {
            commands::build::build(&store, &codes, &cli.data.join("laws")).await?;
            Ok(())
        }
        Command::Site { out } => site::generate(&cli.data.join("laws"), &out),
        Command::Update { pause, force } => {
            let pause = Duration::from_secs(pause);
            commands::update::update(
                &store,
                &CbdClient::new(pause)?,
                &KeneshClient::new(pause)?,
                &cli.data.join("laws"),
                force,
            )
            .await
        }
    }
}
