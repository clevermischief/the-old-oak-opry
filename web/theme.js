// Light or dark, decided before the page is painted. This file is loaded from the page's head
// as an ordinary script, after the stylesheets, so that nothing is drawn in the wrong theme.
// "auto" follows the phone. A parent's own choice is kept on that phone only.
(function () {
  var KEY = "opry-theme";
  var phone = window.matchMedia("(prefers-color-scheme: dark)");

  function choice() {
    try {
      var kept = localStorage.getItem(KEY);
      return kept === "light" || kept === "dark" ? kept : "auto";
    } catch (error) {
      return "auto";
    }
  }

  function apply() {
    var picked = choice();
    var root = document.documentElement;
    root.dataset.theme = picked === "auto" ? (phone.matches ? "dark" : "light") : picked;
    // The colour of the phone's status bar comes from the same tokens as the page.
    var bar = document.querySelector('meta[name="theme-color"]');
    if (bar) bar.content = getComputedStyle(root).getPropertyValue("--surface-page").trim();
  }

  function set(value) {
    try {
      if (value === "light" || value === "dark") localStorage.setItem(KEY, value);
      else localStorage.removeItem(KEY);
    } catch (error) {
      // A phone that keeps nothing still follows its own setting.
    }
    apply();
  }

  window.opryTheme = { choice: choice, set: set };
  phone.addEventListener("change", apply);
  apply();
})();
