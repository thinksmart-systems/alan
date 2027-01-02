import { signal, Text, View } from "nsh";
import { createSelection } from "./selection";

export interface Entry { key: string; label: string; visible: boolean }

export function Board(props: {entries: Entry[]}) {
  const rows = signal<Entry[]>(props.entries);
  const selected = signal(props.entries.length ? props.entries[0].key : "");
  const filtered = signal(false);
  const visible = () => rows().filter(item => !filtered() || item.visible);
  const matching = (key: string) => rows().filter(row => row.key === key);
  const selection = createSelection({
    keys: () => [selected()],
    order: () => visible().map(item => item.key),
    set: keys => {
      if (keys.length !== 1 || matching(keys[0]).length !== 1) return false;
      selected.set(keys[0]);
      return true;
    }
  });
  function caption() {
    const matches = matching(selected());
    if (!matches.length) return "Selection missing";
    if (matches.length > 1) return "Selection ambiguous";
    return filtered() && !matches[0].visible ? "Selection hidden" : matches[0].label;
  }
  function pick() {
    const items = visible();
    if (items.length) selection.select(items[items.length - 1].key, { reason: "pointer" });
  }
  return <View>
    <Text onPress={pick}>Pick last</Text>
    <Text onPress={() => filtered.set(!filtered())}>Toggle filter</Text>
    <Text onPress={() => rows.set([])}>Clear data</Text>
    <Text onPress={() => rows.set([...props.entries, ...props.entries])}>Repeat keys</Text>
    <Text onPress={() => rows.set(props.entries)}>Restore data</Text>
    <Text>{caption()}</Text>
    <Text>Visible {visible().length}</Text>
  </View>;
}
