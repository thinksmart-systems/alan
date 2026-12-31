(() => {
  const deny = (label) => function () {
    throw new TypeError(label + " is disabled in codemode");
  };
  const replace = (fn, value, tamed = false) => {
    Object.defineProperty(Object.getPrototypeOf(fn), "constructor", {
      value, writable: tamed, enumerable: false, configurable: tamed,
    });
  };
  const blocked = deny("the Function constructor");
  blocked.prototype = Function.prototype;
  replace(function () {}, blocked, true);
  replace(async function () {}, deny("the AsyncFunction constructor"));
  replace(function* () {}, deny("the GeneratorFunction constructor"));
  replace(async function* () {}, deny("the AsyncGeneratorFunction constructor"));
  Object.defineProperty(globalThis, "Function", {
    value: blocked, writable: false, configurable: false,
  });
  delete globalThis.eval;
  const tamed = [
    "constructor", "toString", "toLocaleString", "valueOf",
    "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toJSON",
  ];
  const tame = (proto) => {
    for (const name of tamed) {
      const d = Object.getOwnPropertyDescriptor(proto, name);
      if (!d || !("value" in d) || !d.writable) continue;
      const value = d.value;
      Object.defineProperty(proto, name, {
        get() { return value; },
        set(v) {
          if (this === proto) {
            throw new TypeError(`Cannot assign to read only property '${name}'`);
          }
          Object.defineProperty(this, name, {
            value: v, writable: true, enumerable: true, configurable: true,
          });
        },
        enumerable: d.enumerable,
        configurable: false,
      });
    }
  };
  for (const proto of [
    Object.prototype, Array.prototype, Function.prototype, String.prototype, Number.prototype,
    Boolean.prototype, Symbol.prototype, RegExp.prototype, Promise.prototype, Map.prototype,
    Set.prototype, WeakMap.prototype, WeakSet.prototype, Date.prototype,
    Object.getPrototypeOf(Uint8Array.prototype),
  ]) {
    tame(proto);
    Object.freeze(proto);
  }
})();
