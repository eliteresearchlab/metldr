// The saved theme goes on before the module loads, so the page never flashes another one.
globalThis.chrome?.storage?.local.get("theme").then(({ theme }) => {
  if (theme) document.documentElement.dataset.theme = theme;
}, () => {});
try {
  const { default: init } = await import("./pkg/welcome_runtime.js");
  await init();
} catch {
  document.getElementById("boot-status").textContent =
    "Setup could not load. You can still read this page and open Help. Reload to try again.";
}
