import { runtimeInfo } from "nsh";
import { expect, open, test } from "nsh/test";
import { aboveOne, count, labels } from "./commands";

const engine = runtimeInfo().engine;

test(`an app uses the tested functions on ${engine}`, async () => {
  const app = await open("./App.tsx");
  expect(app.texts()).toContain(`${engine} 2 '2,'3`);
});

test(`Code Mode and saved command inputs on ${engine}`, () => {
  expect(labels([-7, 4, 0, 16])).toEqual(["'4", "'0", "'16"]);
  expect(labels([4, 6, -3])).toEqual(["'4", "'6"]);
  expect(labels([12, 36, 87])).toEqual(["'12", "'36", "'87"]);
});

test(`project helper and migrated count on ${engine}`, () => {
  expect(aboveOne([1, 2, 3])).toEqual([2, 3]);
  expect(count([1, 2])).toBe(2);
  expect(count(aboveOne([-3, 0, 1]))).toBe(0);
  expect(count(aboveOne([9, 1, 1, 4]))).toBe(2);
});
