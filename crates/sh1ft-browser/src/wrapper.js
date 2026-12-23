// sh1ft's code, run in a frame's `sh1ft` world right after Playwright's injected script, in the
// same function scope (inject.rs builds the whole): `module`, `lastRef` and
// `renderAriaSnapshotAsYaml` are the script's own names there. inject.rs fills in the two
// placeholders, the options and the floor, before the evaluation.

// A global read by value can be the page's markup: an element's id, or the name of a form, an
// image or an embed, names a window property in every world, this one included. sh1ft's own
// globals are own data properties of this world's global, made with `defineProperty`; named
// access never makes one.
const own = (name) => {
  const found = Object.getOwnPropertyDescriptor(globalThis, name);
  return found && "value" in found ? found.value : undefined;
};

// What every instance of this world shares: whether the getters are in, and the highest
// reference number any of them gave (the elements' `_ariaRef` is shared by the world).
let world = own("__sh1ftWorld");
const firstInstance = world === undefined;
if (firstInstance) {
  world = { highest: 0 };
  Object.defineProperty(globalThis, "__sh1ftWorld", { value: world });
}

// Spec "Passwords are hidden": the script reads an input's value through these three getters,
// so they answer a mask for a sensitive input, in this world only (prototypes are per world:
// the page sees its real values). Installed once per world, over the native getters.
if (firstInstance) {
  const descriptor = (proto, name) => Object.getOwnPropertyDescriptor(proto, name);
  const nativeValue = descriptor(HTMLInputElement.prototype, "value");
  const nativeType = descriptor(HTMLInputElement.prototype, "type").get;
  const nativeAttrValue = descriptor(Attr.prototype, "value");
  const nativeAttrName = descriptor(Attr.prototype, "localName").get;
  const nativeOwner = descriptor(Attr.prototype, "ownerElement").get;
  const nativeGetAttribute = Element.prototype.getAttribute;
  const MARKS = ["current-password", "new-password", "one-time-code"];
  // The watcher's set: every input sensitive at any moment since the document loaded.
  const set = own("__sh1ftSensitive");
  const remembered = set instanceof WeakSet ? set : undefined;
  const sensitive = (element) => {
    if (!(element instanceof HTMLInputElement)) return false;
    if (remembered && remembered.has(element)) return true;
    if (nativeType.call(element) === "password") return true;
    const autocomplete = nativeGetAttribute.call(element, "autocomplete") || "";
    return autocomplete.toLowerCase().split(/\s+/).some((token) => MARKS.includes(token));
  };
  // An empty value hides nothing: it stays empty, as Playwright prints it.
  const mask = (value) => (value ? `<hidden, ${[...value].length} characters>` : value);
  Object.defineProperty(HTMLInputElement.prototype, "value", {
    ...nativeValue,
    get() {
      const value = nativeValue.get.call(this);
      return sensitive(this) ? mask(value) : value;
    },
  });
  Object.defineProperty(Attr.prototype, "value", {
    ...nativeAttrValue,
    get() {
      const value = nativeAttrValue.get.call(this);
      const hidden = nativeAttrName.call(this) === "value" && sensitive(nativeOwner.call(this));
      return hidden ? mask(value) : value;
    },
  });
  Element.prototype.getAttribute = function getAttribute(name) {
    const value = nativeGetAttribute.call(this, name);
    const hidden = value !== null && String(name).toLowerCase() === "value" && sensitive(this);
    return hidden ? mask(value) : value;
  };
}

const injected = new (module.exports.InjectedScript())(globalThis, SH1FT_OPTIONS);
// No reference is given twice in a task: this frame's numbers start above the highest the task
// has seen for it, and above any number another instance of this world gave. `sync` runs
// around each snapshot, so instances made at the same moment never give the same number either.
const sync = () => {
  lastRef = world.highest = Math.max(lastRef, world.highest);
  return lastRef;
};
lastRef = SH1FT_FLOOR;
return {
  injected,
  refs: new Map(),
  render: renderAriaSnapshotAsYaml,
  floor: SH1FT_FLOOR,
  sync,
};
