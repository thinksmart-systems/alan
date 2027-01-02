import { mount, signal, Text, View, host } from "nsh";

type Run = { id: string; delta: number };
const rows = signal<Run[]>([]);
const selected = signal("a");
host.on<Run[]>("observed", data => rows.set(data));
function App() {
  const local = signal(0);
  const hits = () => rows().filter(r => r.delta >= 0);
  const caption = () => hits().some(r => r.id === selected()) ? selected() : "hidden";
  return <View>
    <Text onPress={() => { selected.set("b"); local.set(local() + 1); }}>Select b</Text>
    <Text>{`all ${hits().length} · ${caption()} · ${selected()} · local ${local()}`}</Text>
  </View>;
}
mount(App);
