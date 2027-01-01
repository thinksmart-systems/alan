import { runtimeInfo } from "nsh";
import { expect, test } from "nsh/test";
import { runs } from "./commands";

const engine = runtimeInfo().engine;

test(`runs groups consecutive equal labels on ${engine}`, () => {
  expect(runs(["a", "a", "b", "a", "a", "a", "c"])).toEqual([
    { label: "a", count: 2 },
    { label: "b", count: 1 },
    { label: "a", count: 3 },
    { label: "c", count: 1 },
  ]);
});

test(`runs handles empty and single inputs on ${engine}`, () => {
  expect(runs([])).toEqual([]);
  expect(runs(["x"])).toEqual([{ label: "x", count: 1 }]);
});

test(`runs does not mutate its input on ${engine}`, () => {
  const input = ["p", "p", "q"];
  const snapshot = [...input];
  const result = runs(input);
  expect(input).toEqual(snapshot);
  expect(result).toEqual([
    { label: "p", count: 2 },
    { label: "q", count: 1 },
  ]);
});
