(() => {
  delete globalThis.Date;
  delete Math.random;
  delete globalThis.performance;
  const {parse, stringify} = JSON;
  const {isSafeInteger} = Number;
  const {isArray} = Array;
  const {getPrototypeOf, prototype} = Object;
  const encode = value => stringify(value, (_, x) => {
    if (typeof x === "string" || typeof x === "boolean" || isSafeInteger(x)) return x;
    if (x && (isArray(x) || getPrototypeOf(x) === prototype || getPrototypeOf(x) === null)) return x;
    throw new TypeError("Expected a command value");
  });
  return (fn, data, request) => {
    const call = (name, x) => parse(request(name, encode(x)));
    return encode(fn(parse(data), call));
  };
})()
