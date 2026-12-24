// Поиск по названиям актов и статей: индекс — search.json, всё в браузере.
(function () {
  var input = document.getElementById("q");
  var list = document.getElementById("results");
  if (!input || !list) return;
  var items = null;
  fetch("search.json")
    .then(function (r) { return r.json(); })
    .then(function (data) { items = data; show(); });

  function show() {
    list.textContent = "";
    var words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
    if (!items || words.length === 0 || input.value.trim().length < 2) return;
    var shown = 0;
    for (var i = 0; i < items.length && shown < 50; i++) {
      var title = items[i][0].toLowerCase();
      if (!words.every(function (w) { return title.indexOf(w) >= 0; })) continue;
      var li = document.createElement("li");
      var a = document.createElement("a");
      a.href = items[i][1];
      a.textContent = items[i][0];
      li.appendChild(a);
      list.appendChild(li);
      shown++;
    }
  }
  input.addEventListener("input", show);
})();
