import { mount, signal, Text, View } from "nsh";
import { createListbox, type ListboxItem } from "./listbox";
function App() {
  const key = signal<string | null>("compare");
  const items: ListboxItem<string>[] = [
    {key:"compare", label:"Compare"},
    {key:"apply", label:"Apply", disabled:true},
    {key:"undo", label:"Undo"}
  ];
  const list = createListbox<string>({items: () => items, highlighted: () => key(),
     onHighlight: next => key.set(next)});
  return <View>
    <Text onPress={() => list.onKeyDown({key:"ArrowDown"})}>Next action</Text>
    <Text>{key() ?? "none"}</Text>
  </View>;
}
mount(App);
