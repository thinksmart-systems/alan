// Same expressions as the trusted Alan cases. Only the bindings need types.
export const labels: (xs: number[]) => string[] = xs => xs.filter(v => v >= 0).map(v => "'" + v);
export const aboveOne: (xs: number[]) => number[] = xs => xs.filter(x => x > 1);
export const count: (xs: number[]) => number = xs => xs.length;

export type Run = { label: string; count: number };

export const runs: (xs: string[]) => Run[] = xs => {
  const out: Run[] = [];
  for (const label of xs) {
    const last = out.length > 0 ? out[out.length - 1] : undefined;
    if (last !== undefined && last.label === label) {
      out[out.length - 1] = { label: last.label, count: last.count + 1 };
    } else {
      out.push({ label, count: 1 });
    }
  }
  return out;
};
