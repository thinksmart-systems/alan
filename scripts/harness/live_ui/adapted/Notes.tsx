import { mount } from "nsh";
import { Board } from "./Board";
const notes = [{path: "a.md", topic: "Kitchen", tags: ["recipe"]}, {path:"b.md",topic:"Calendar",tags:[]},{path:"c.md",topic:"Schedule",tags:["work"]}];
function App() {
  return <Board entries={notes.map(n => ({key: n.path, label: n.topic, visible: n.tags.includes("recipe")}))}/>;
}
mount(App);
