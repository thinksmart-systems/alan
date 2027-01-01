import { request as __request } from "host:commands";

Math.random = undefined as any;

function __encode(x: any): string {
  return JSON.stringify(x, (_key: string, v: any): any => {
    if (typeof v === "string" || typeof v === "boolean" || Number.isSafeInteger(v)) return v;
    if (v && (Array.isArray(v) || Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null)) return v;
    throw new TypeError("Expected a command value");
  });
}

function __call(name: string, x: any): any {
  return JSON.parse(__request(name, __encode(x)));
}

export function run(data: string): string {
  return __encode(__evaluate(JSON.parse(data), __call, { Math }));
}
