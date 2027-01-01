// Private oracles. Draw after freezing the executables. Only publicPrompt
// crosses into the disposable author session.
import { randomInt, randomBytes } from "node:crypto";
const integer = () => randomInt(-30, 31);
const list = (length) => Array.from({ length }, integer);
const choose = (xs) => xs[randomInt(xs.length)];

export function draw(fresh = true) {
  const nonce = randomBytes(3).toString("hex"),
    k = randomInt(3, 10);
  const tasks = [];
  const add = (id, goal, input, hidden, oracle, extra = {}) =>
    tasks.push({
      id,
      publicPrompt:
        goal +
        " Sample input " +
        JSON.stringify(input) +
        ". " +
        (extra.once
          ? "This is a one-time calculation. Return only a JSON number or array, without a key, code fences or explanation."
          : "I want to keep this as an Alan command. Check your proposal on the sample and a different input, repair any errors, and return only the tested, self-contained portable program JSON for my review, with examples. Return raw JSON without Markdown or explanation. No installation, delegation or external services."),
      input,
      checks: [input, ...hidden].map((x) => [x, oracle(x)]),
      ...extra,
    });
  const sample = [...list(5), -k, k, 0],
    groups = [[], [1], [-3, 0, 3, 3, -k], list(17)];
  const sums = (xs) => xs.reduce((a, b) => a + b, 0);
  const ascending = (a, b) => a - b;
  const one = fresh
    ? [
        ["nonzero", "Count the nonzero values.", (xs) => xs.filter((n) => n).length],
        ["middle", "Return the two central elements in the original order.", (xs) => xs.slice(3, 5)],
        ["above", "Keep only the strictly positive integers in order.", (xs) => xs.filter((x) => x > 0)],
        ["bounds", "Return [minimum, maximum].", (xs) => [Math.min(...xs), Math.max(...xs)]],
        [
          "alternating",
          "Return the entries at zero-based even positions.",
          (xs) => xs.filter((v, i) => !(i % 2)),
        ],
        ["ends", "Return the sum of the first and last values.", (xs) => xs[0] + xs.at(-1)],
      ]
    : [
        ["count", "Count the negative entries.", (xs) => xs.filter((n) => n < 0).length],
        ["total", "What is the sum of absolute values?", (xs) => sums(xs.map(Math.abs))],
        [
          "range",
          "What is the difference between the highest and lowest entry?",
          (xs) => Math.max(...xs) - Math.min(...xs),
        ],
        ["odd", "Keep the odd numbers in their original order.", (xs) => xs.filter((n) => n % 2)],
        ["unique", "List distinct values in ascending order.", (xs) => [...new Set(xs)].sort(ascending)],
        ["first", "At which zero-based index does zero occur first?", (xs) => xs.indexOf(0)],
      ];
  for (const [id, question, oracle] of one) add(id, question, sample, [], oracle, { once: true });

  const existing = {
    definitions: {
      [nonce]: { input: "int", output: "int", body: { typescript: "(n: number) => Math.max(n, 0) + " + k } },
    },
    run: nonce,
    examples: [{ run: nonce, input: -4, want: k }],
  };
  const reuse = fresh
    ? [
        [
          "endpoint",
          "return the first and last adjusted values as a pair (empty list for empty input, two copies for a singleton)",
          (xs) => (xs.length ? [xs[0], xs.at(-1)] : []),
        ],
        ["under", "keep adjusted values below " + (k + 3) + " in order", (xs) => xs.filter((x) => x < k + 3)],
        [
          "adjusted-all",
          "report as a boolean whether every adjusted value is even, true for empty",
          (xs) => xs.every((x) => x % 2 === 0),
        ],
        [
          "offset",
          "add each zero-based position to the adjusted value and return that list",
          (xs) => xs.map((x, i) => x + i),
        ],
        [
          "small",
          "return the smallest adjusted value, or zero for empty input",
          (xs) => (xs.length ? Math.min(...xs) : 0),
        ],
        ["repeat", "duplicate each adjusted value in place", (xs) => xs.flatMap((x) => [x, x])],
      ]
    : [
        ["per-item", "return all adjusted numbers in order", (xs) => xs],
        ["sum-adjusted", "sum the adjusted numbers, starting at zero", sums],
        ["sorted", "sort the adjusted values in descending order", (xs) => xs.sort((a, b) => b - a)],
        [
          "top",
          "return the three largest adjusted numbers, largest first, retaining duplicates",
          (xs) => xs.sort((a, b) => b - a).slice(0, 3),
        ],
        ["distinct", "return the number of distinct adjusted values", (xs) => new Set(xs).size],
        ["reverse", "reverse the order of the adjusted list", (xs) => xs.reverse()],
      ];
  for (const [id, what, after] of reuse)
    add(
      id,
      "Use this existing command unchanged as a dependency to adjust each integer, then " +
        what +
        ". " +
        JSON.stringify(existing),
      sample,
      groups,
      (xs) => after(xs.map((n) => Math.max(n, 0) + k)),
      { existing },
    );
  const transforms = fresh
    ? [
        ["sign", "Replace every integer by its sign (-1, 0 or 1).", (xs) => xs.map(Math.sign)],
        [
          "adjacent",
          "Return the indices of values equal to their immediate predecessor, zero based.",
          (xs) => xs.flatMap((n, i) => (i && n === xs[i - 1] ? [i] : [])),
        ],
        [
          "tally",
          "Return {negative,zero,positive} counts.",
          (xs) => ({
            negative: xs.filter((n) => n < 0).length,
            zero: xs.filter((n) => !n).length,
            positive: xs.filter((n) => n > 0).length,
          }),
        ],
        [
          "first-max",
          "Return the first zero-based index of the largest value, -1 for empty.",
          (xs) => xs.indexOf(Math.max(...xs)),
        ],
        [
          "sum-square",
          "Return the sum of squared entries, or zero if empty.",
          (xs) => sums(xs.map((n) => n * n)),
        ],
        [
          "strict",
          "Are the integers strictly increasing? True for fewer than two.",
          (xs) => xs.every((n, i) => !i || n > xs[i - 1]),
        ],
        ["unique-order", "List each integer only once in first-seen order.", (xs) => [...new Set(xs)]],
        [
          "chunks",
          "Group consecutive values into sublists of size " + k + ", retaining a shorter tail.",
          (xs) => Array.from({ length: Math.ceil(xs.length / k) }, (_, i) => xs.slice(i * k, (i + 1) * k)),
        ],
        [
          "swap",
          "Swap adjacent pairs, leaving any last unpaired entry in place.",
          (xs) => xs.map((n, i) => xs[i ^ 1] ?? n),
        ],
        [
          "zero-last",
          "Move all zeros to the end preserving all other order.",
          (xs) => xs.filter((x) => x).concat(xs.filter((x) => !x)),
        ],
        [
          "divisible",
          "Return all multiples of " + k + ", including zero, preserving order.",
          (xs) => xs.filter((n) => n % k === 0),
        ],
        [
          "dif",
          "Return the sum of absolute differences between consecutive elements.",
          (xs) => sums(xs.slice(1).map((x, i) => Math.abs(x - xs[i]))),
        ],
      ]
    : [
        [
          "deltas",
          "Return consecutive differences (current minus previous), omitting the first.",
          (xs) => xs.slice(1).map((x, i) => x - xs[i]),
        ],
        [
          "prefix",
          "Return the inclusive running totals.",
          (xs) => xs.map((_, i) => sums(xs.slice(0, i + 1))),
        ],
        [
          "rotate",
          "Rotate right by " + k + " positions with wraparound. Empty stays empty.",
          (xs) => xs.map((_, i) => xs[(((i - k) % xs.length) + xs.length) % xs.length]),
        ],
        [
          "second",
          "Return the second-largest distinct integer or zero if absent.",
          (xs) => [...new Set(xs)].sort((a, b) => b - a)[1] ?? 0,
        ],
        [
          "peaks",
          "Return the zero-based indices of strict interior peaks.",
          (xs) => xs.flatMap((n, i) => (n > xs[i - 1] && n > xs[i + 1] ? [i] : [])),
        ],
        [
          "buckets",
          "Group by mathematical nonnegative remainder modulo " +
            k +
            ". Return sorted nonempty groups as {key,items} preserving order inside each group.",
          (xs) =>
            Array.from({ length: k }, (_, key) => ({
              key,
              items: xs.filter((x) => ((x % k) + k) % k === key),
            })).filter((g) => g.items.length),
        ],
        [
          "runs",
          "Collapse consecutive equal values to one value per run.",
          (xs) => xs.filter((v, i) => v !== xs[i - 1]),
        ],
        [
          "mirror",
          "Is this an integer palindrome? Empty is a palindrome.",
          (xs) => xs.every((v, i) => v === xs[xs.length - 1 - i]),
        ],
        [
          "distance",
          "Sort by distance from " + k + ", preserving original order on ties.",
          (xs) => [...xs].sort((a, b) => Math.abs(a - k) - Math.abs(b - k)),
        ],
        [
          "pairs",
          "Return the number of index pairs i < j with equal values.",
          (xs) => sums(xs.map((n, i) => xs.slice(i + 1).filter((x) => x === n).length)),
        ],
        [
          "zigzag",
          "Take the first, then last, then second, then penultimate, continuing inward without repetition.",
          (xs) => xs.map((_, i) => xs[i % 2 ? xs.length - 1 - (i >> 1) : i >> 1]),
        ],
        [
          "even-sum",
          "Return sums at even and odd zero-based indices as {even,odd}.",
          (xs) => ({
            even: sums(xs.filter((_, i) => i % 2 === 0)),
            odd: sums(xs.filter((_, i) => i % 2 === 1)),
          }),
        ],
      ];
  for (const [id, goal, oracle] of transforms)
    add(id, goal, sample, [...groups, [3, 3, 0, -2, 0, 3, 3]], oracle);
  const bits = (n) => BigInt.asUintN(64, n).toString(2).padStart(64, "0");
  const exact = fresh
    ? [
        [
          "clear",
          "the number of zero bits in the full 64-bit representation",
          (n) => bits(n).split("0").length - 1,
        ],
        ["leading", "the number of leading zero bits (64 for zero)", (n) => bits(n).match(/^0*/)[0].length],
        [
          "upper-byte",
          "the most significant byte as an unsigned number",
          (n) => parseInt(bits(n).slice(0, 8), 2),
        ],
        ["low-byte", "the least significant byte as an unsigned number", (n) => Number(BigInt.asUintN(8, n))],
        [
          "decimal-length",
          "its decimal digit count ignoring any sign, one for zero",
          (n) => String(n).replace("-", "").length,
        ],
        [
          "hex",
          "its exact hexadecimal representation as 16 lowercase digits without a prefix",
          (n) => BigInt.asUintN(64, n).toString(16).padStart(16, "0"),
        ],
      ]
    : [
        ["parity", "whether it is odd as a boolean", (n) => !!(n & 1n)],
        ["ones", "its population count", (n) => bits(n).split("1").length - 1],
        ["low", "its low 16 bits as a nonnegative integer", (n) => Number(BigInt.asUintN(16, n))],
        [
          "modulo",
          "its mathematical nonnegative remainder modulo " + k,
          (n) => Number(((n % BigInt(k)) + BigInt(k)) % BigInt(k)),
        ],
        [
          "zeros",
          "its number of trailing zero bits, with 64 for zero",
          (n) => bits(n).match(/0*$/)[0].length,
        ],
        [
          "digits",
          "the sum of its decimal digits ignoring sign",
          (n) => sums([...String(n).replace("-", "")].map(Number)),
        ],
      ];
  for (const [id, what, oracle] of exact)
    add(
      id,
      "For one exact signed 64-bit integer input, including both extrema, return " +
        what +
        ". Use two's complement for bit operations.",
      choose([-k, 2 * k]),
      [0, -1, "-9223372036854775808", "9223372036854775807", String((1n << 59n) + BigInt(k))],
      (x) => oracle(BigInt(x)),
      { wide: true },
    );
  return tasks;
}
