import { expect, open, test } from "nsh/test";
test("hold selection on a filtered object", async () => {
 const app = await open("./App.tsx");
 await app.waitFor("macOS");
 await app.press("Pick last");
 await app.waitFor("Linux");
 await app.press("Toggle filter");
 await app.waitFor("Selection hidden");
 expect(app.shows("Visible 1")).toBe(true);
 await app.press("Toggle filter");
 await app.waitFor("Linux");
 expect(app.shows("Visible 2")).toBe(true);
});

test("same selection component, notes", async () => {
 const app = await open("./Notes.tsx");
 await app.waitFor("Kitchen");
 await app.press("Pick last");
 await app.waitFor("Schedule");
 await app.press("Toggle filter");
 await app.waitFor("Selection hidden");
 expect(app.shows("Visible 1")).toBe(true);
 await app.press("Toggle filter");
 await app.waitFor("Schedule");
 expect(app.shows("Visible 3")).toBe(true);
});

test("missing and ambiguous choices never move to a neighbor", async () => {
  const app = await open("./Notes.tsx");
  await app.waitFor("Kitchen");
  await app.press("Pick last");
  await app.waitFor("Schedule");
  await app.press("Clear data");
  await app.waitFor("Selection missing");
  await app.press("Pick last");
  await app.press("Repeat keys");
  await app.waitFor("Selection ambiguous");
  await app.press("Toggle filter");
  await app.press("Pick last");
  await app.waitFor("Selection ambiguous");
  await app.press("Restore data");
  await app.waitFor("Selection hidden");
  await app.press("Toggle filter");
  await app.waitFor("Schedule");
});
