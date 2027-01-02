import { expect, open, test } from "nsh/test";
test("skip disabled action", async () => {
 const app = await open("./App.tsx");
 await app.waitFor("compare");
 await app.press("Next action");
 expect(app.shows("undo")).toBe(true);
 await app.press("Next action");
 expect(app.shows("compare")).toBe(true);
});
