// Runs in the `sh1ft` world of every document, before the page's own scripts. Keeps in
// `__sh1ftSensitive` every input that was sensitive at any moment since the document loaded, so
// a password the owner typed stays hidden after a "show" button made it plain text.
(() => {
  const sensitive = new WeakSet();
  Object.defineProperty(globalThis, "__sh1ftSensitive", { value: sensitive });
  const MARKS = ["current-password", "new-password", "one-time-code"];
  const marked = (autocomplete) =>
    (autocomplete || "").toLowerCase().split(/\s+/).some((t) => MARKS.includes(t));
  const isInput = (node) => node && node.nodeType === 1 && node.localName === "input";
  const note = (node) => {
    if (isInput(node) && (node.type === "password" || marked(node.getAttribute("autocomplete")))) {
      sensitive.add(node);
    }
  };
  const OPTIONS = {
    childList: true, subtree: true, attributes: true,
    attributeFilter: ["type", "autocomplete"], attributeOldValue: true,
  };
  const observed = new WeakSet();
  const observe = (root) => {
    if (observed.has(root)) return;
    observed.add(root);
    observer.observe(root, OPTIONS);
    scan(root);
  };
  // `root` itself and everything under it, open shadow roots included.
  const scan = (root) => {
    const nodes = root.nodeType === 1 ? [root, ...root.querySelectorAll("*")] : root.querySelectorAll("*");
    for (const node of nodes) {
      note(node);
      if (node.shadowRoot) observe(node.shadowRoot);
    }
  };
  const observer = new MutationObserver((records) => {
    for (const record of records) {
      if (record.type === "childList") {
        for (const node of record.addedNodes) if (node.nodeType === 1) scan(node);
      } else if (isInput(record.target)) {
        const old = record.oldValue || "";
        const was = record.attributeName === "type" ? old.toLowerCase() === "password" : marked(old);
        if (was) sensitive.add(record.target);
        note(record.target);
      }
    }
  });
  observe(document);
  document.addEventListener("DOMContentLoaded", () => scan(document), true);
  // A focus or a keystroke in a shadow root not seen yet: note the input, observe its root.
  const touched = (event) => {
    const path = event.composedPath();
    note(path[0]);
    for (const node of path) if (node.nodeType === 11 && node.host) observe(node);
  };
  for (const type of ["focusin", "input", "change"]) document.addEventListener(type, touched, true);
})();
