// Dependencies are installed for this opt-in offline calibration only.
import { Tokenizer } from "@huggingface/tokenizers";
import { getEncoding } from "js-tiktoken";
export function counts(config, texts, n) {
  const model = new Tokenizer(config, {});
  const result = {
    deepseek: texts.map((text) => model.encode(text, { add_special_tokens: false }).ids.length),
  };
  for (const name of ["o200k_base", "cl100k_base"]) {
    const enc = getEncoding(name);
    result[name] = texts.slice(0, n).map((s) => enc.encode(s, [], []).length);
  }
  return result;
}
