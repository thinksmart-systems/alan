import { request as __request, cwd as __cwd, finish as __finish, writeLog as __log } from "host:alan";

const __errors = new Map<Error, number>();
async function __send(op: string, args: any): Promise<any> {
  if (op !== "propose" && op !== "llm_decide" && op !== "mcp_read_only") {
    const name = op === "grep" || op === "glob" ? args.pattern : args.path;
    if (typeof name !== "string" && !(op === "list" && name == null)) throw new TypeError("Expected a string");
    if (args.opts != null && typeof args.opts !== "object") throw new TypeError("Expected options");
  }
  const encoded = JSON.stringify(args);
  if (encoded === undefined) throw new TypeError("Expected JSON");
  const reply = JSON.parse(await __request(op, encoded));
  if (reply.error) {
    const error = new Error(reply.error.message);
    (error as any).code = reply.error.code;
    __errors.set(error, reply.error.id);
    throw error;
  }
  return reply.ok;
}
function __format(value: any): string {
  if (typeof value === "string") return value;
  if (value instanceof Error) return value.message;
  try { return JSON.stringify(value) ?? String(value); }
  catch { return String(value); }
}
function __write(...args: any[]): void {
  __log(args.map(__format).join(" "));
}
const __ns = Object.freeze({
  cwd: () => __cwd(),
  list: (path?: string): Promise<AlanEntry[]> => __send("list", path == null ? {} : { path }),
  stat: (path: string): Promise<AlanStat> => __send("stat", { path }),
  read: (path: string, opts?: AlanReadOptions): Promise<string> => __send("read", { path, opts: opts ?? {} }),
  readJson: async (path: string, opts?: AlanReadOptions) => JSON.parse(await __send("read", { path, opts: opts ?? {} })),
  grep: (pattern: string, opts?: AlanGrep): Promise<AlanMatch[]> => __send("grep", { pattern, opts: opts ?? {} }),
  glob: (pattern: string, opts?: AlanGlob): Promise<string[]> => __send("glob", { pattern, opts: opts ?? {} }),
});
const __llm = Object.freeze({
  decide: async (request: AlanDecideRequest): Promise<AlanDecideResult> => {
    if (request === null || typeof request !== "object" || Array.isArray(request)) throw new TypeError("Expected a decide request");
    return __send("llm_decide", request);
  },
});
const __mcp = Object.freeze({
  callReadOnly: async (server: string, tool: string, args?: Record<string, any>): Promise<AlanMcpResult> => {
    if (typeof server !== "string" || typeof tool !== "string") throw new TypeError("Expected server and tool strings");
    if (args !== undefined && (args === null || typeof args !== "object" || Array.isArray(args))) throw new TypeError("Expected arguments object");
    return __send("mcp_read_only", { server, tool, arguments: args ?? {} });
  },
});
const __alan = Object.freeze({
  ns: __ns,
  llm: __llm,
  mcp: __mcp,
  log: __write,
  propose: async (action: Record<string, any>): Promise<AlanProposalReceipt> => {
    if (action === null || typeof action !== "object" || Array.isArray(action)) throw new TypeError("Expected an action");
    return __send("propose", action);
  },
});
const __console = Object.freeze({ log: __write, warn: __write, error: __write, info: __write });
function __deny(): void { throw new TypeError("Read-only binding"); }
async function __main(): Promise<void> {
  const root: any = {};
  Object.defineProperty(root, "alan", { get: () => __alan, set: __deny });
  Object.defineProperty(root, "console", { get: () => __console, set: __deny });
  Object.freeze(Object.prototype);
  Object.freeze(Array.prototype);
  Object.freeze(String.prototype);
  Object.freeze(Number.prototype);
  Object.freeze(Boolean.prototype);
  Object.freeze(Symbol.prototype);
  Object.freeze(RegExp.prototype);
  Object.freeze(Promise.prototype);
  Object.freeze(Map.prototype);
  Object.freeze(Set.prototype);
  Object.freeze(WeakMap.prototype);
  Object.freeze(WeakSet.prototype);
  Object.freeze(Date.prototype);
  Object.freeze(Object.getPrototypeOf(Uint8Array.prototype));
  Object.freeze(Object.getPrototypeOf(() => {}));
  Object.freeze(Object.getPrototypeOf(async () => {}));
  try {
    const answer = await __evaluate(__alan, __console, root);
    __finish(JSON.stringify(answer) ?? "null", 0);
  } catch (e) {
    const id = __errors.get(e as Error);
    if (id !== undefined) {
      __finish("", id);
    } else {
      let message = "TypeScript evaluation failed";
      try { message = __format(e) || message; } catch {}
      __finish(message, -1);
    }
  }
}
__main();
