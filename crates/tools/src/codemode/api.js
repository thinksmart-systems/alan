((nsCall, logPush, initialCwd) => {
  const ns = Object.freeze({
    cwd() {
      return initialCwd;
    },
    stat(path) {
      if (typeof path !== "string") {
        return Promise.reject(new TypeError("alan.ns.stat(path) expects a string path"));
      }
      return nsCall("stat", JSON.stringify({ path }));
    },
    list(path) {
      if (path !== undefined && path !== null && typeof path !== "string") {
        return Promise.reject(new TypeError("alan.ns.list(path?) expects an optional string path"));
      }
      return nsCall("list", JSON.stringify(path == null ? {} : { path }));
    },
    read(path, opts) {
      if (typeof path !== "string") {
        return Promise.reject(new TypeError("alan.ns.read(path, opts?) expects a string path"));
      }
      if (opts !== undefined && opts !== null && typeof opts !== "object") {
        return Promise.reject(new TypeError("alan.ns.read opts must be an object"));
      }
      return nsCall("read", JSON.stringify({ path, opts: opts ?? {} }));
    },
    async readJson(path, opts) {
      if (typeof path !== "string") {
        throw new TypeError("alan.ns.readJson(path, opts?) expects a string path");
      }
      const raw = await ns.read(path, opts);
      return JSON.parse(raw);
    },
    glob(pattern, opts) {
      if (typeof pattern !== "string") {
        return Promise.reject(new TypeError("alan.ns.glob(pattern, opts?) expects a string pattern"));
      }
      if (opts !== undefined && opts !== null && typeof opts !== "object") {
        return Promise.reject(new TypeError("alan.ns.glob opts must be an object"));
      }
      return nsCall("glob", JSON.stringify({ pattern, opts: opts ?? {} }));
    },
    grep(pattern, opts) {
      if (typeof pattern !== "string") {
        return Promise.reject(new TypeError("alan.ns.grep(pattern, opts?) expects a string pattern"));
      }
      if (opts !== undefined && opts !== null && typeof opts !== "object") {
        return Promise.reject(new TypeError("alan.ns.grep opts must be an object"));
      }
      return nsCall("grep", JSON.stringify({ pattern, opts: opts ?? {} }));
    },
  });
  const formatArg = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.stack || value.message || String(value);
    try {
      const encoded = JSON.stringify(value);
      return encoded === undefined ? String(value) : encoded;
    } catch {
      return String(value);
    }
  };
  const alanObj = Object.freeze({
    ns,
    propose(action) {
      if (action === null || typeof action !== "object" || Array.isArray(action)) {
        return Promise.reject(new TypeError("alan.propose(action) expects a proposal object"));
      }
      let encoded;
      try {
        encoded = JSON.stringify(action);
      } catch {
        return Promise.reject(new TypeError("alan.propose(action) must be JSON-serializable"));
      }
      if (encoded === undefined) {
        return Promise.reject(new TypeError("alan.propose(action) must be JSON-serializable"));
      }
      return nsCall("propose", encoded);
    },
    log(...args) {
      logPush(args.map(formatArg).join(" "));
    },
  });
  const consoleObj = Object.freeze({
    log: alanObj.log,
    info: alanObj.log,
    warn: alanObj.log,
    error: alanObj.log,
  });
  Object.defineProperty(globalThis, "alan", {
    value: alanObj,
    writable: false,
    enumerable: true,
    configurable: false,
  });
  Object.defineProperty(globalThis, "console", {
    value: consoleObj,
    writable: false,
    enumerable: true,
    configurable: false,
  });
})
