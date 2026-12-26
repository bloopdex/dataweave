(function () {
  var t = null;
  try { t = localStorage.getItem("weftcheck.theme"); } catch { /* storage may be disabled */ }
  if (t !== "light" && t !== "dark") t = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  document.documentElement.dataset.theme = t;
})();
