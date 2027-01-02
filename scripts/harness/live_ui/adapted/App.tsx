import { mount } from "nsh";
import { Board } from "./Board";
const builds = [{run: 42, job: "macOS", state: "blocked"}, {run: 18, job: "Linux", state: "done"}];
function App() {
  return <Board entries={builds.map(b => ({key: String(b.run), label: b.job, visible: b.state !== "done"}))}/>;
}
mount(App);
