import { mount, runtimeInfo, Text } from "nsh";
import { aboveOne, count, labels } from "./commands";

mount(() => {
  const rows = aboveOne([1, 2, 3]);
  return <Text>{`${runtimeInfo().engine} ${count(rows)} ${labels(rows).join(",")}`}</Text>;
});
