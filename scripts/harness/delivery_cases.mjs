import { sandboxChecks } from "./engineering_grade.mjs";
export const CASES = {
  backoff: [
    "backoff(n, cap)",
    "2**n",
    "第 n 次重试等待 2 的 n 次方秒，n 为非负整数，结果最多 cap，须支持很大的 n 而不构造巨型整数。",
    "eq(backoff(0,7),1);eq(backoff(3,5),5);eq(backoff(10000,10),10);eq(backoff(1,0),0)",
  ],
  deadline: [
    "remaining(limit, elapsed)",
    "limit-elapsed",
    "余量下限为0，limit 为 null 表示无限并返回 null，负 elapsed 按零算。",
    "eq(remaining(null,3),null);eq(remaining(5,7),0);eq(remaining(7,-3),7);eq(remaining(3,2),1)",
  ],
  dedup: [
    "unique(ids)",
    "[...new Set(ids)]",
    "过滤 null，按首次出现顺序去重返回列表，保留零和空字符串，输入可能是迭代器。",
    "eq(unique([4,0,4,'',null,2,''].values()),[4,0,'',2]);eq(unique([]),[])",
  ],
  cursor: [
    "page(rows, cursor, count)",
    "rows.slice(0,count)",
    "rows 是递增整数列表，返回严格大于 cursor 的前 count 项，cursor 为 null 从头开始，count 非正返回空列表。",
    "eq(page([1,4,6],4,2),[6]);eq(page([1,4],2,1),[4]);eq(page([0],null,1),[0]);eq(page([1,2],0,-1),[])",
  ],
  usage: [
    "uncached(total, hit)",
    "total-hit",
    "返回未命中的数量，hit 为 null 或负数视为0，返回值在0和非负整数 total 之间。",
    "eq(uncached(3,null),3);eq(uncached(2,4),0);eq(uncached(6,-1),6);eq(uncached(5,1),4)",
  ],
  receipt: [
    "committed(events)",
    "[...events]",
    "events 是 (id,status) 对。按 id 首次出现顺序返回最终状态为 ok 的 id 列表。",
    "eq(committed([[2,'err'],[1,'ok'],[2,'ok'],[7,'ok'],[7,'err']]),[2,1]);eq(committed([]),[])",
  ],
  routes: [
    "resolve(routes, name)",
    "routes[name]",
    "按忽略大小写和首尾空白的键查表，首个匹配胜出，未匹配回退到原表 '*' 的值或 null。",
    "eq(resolve({' X ':0,'x':9,'*':1},' x'),0);eq(resolve({'*':2},'no'),2);eq(resolve({},'z'),null)",
  ],
  httpmerge: [
    "merge(base, patch)",
    "{...base,...patch}",
    "合并 HTTP 头，键忽略大小写并输出小写，patch 中 null 表示删除，不能修改输入。",
    "const base={Foo:'a',Bar:'v'}, patch={FOO:'b',bar:null,Z:''};eq(merge(base,patch),{foo:'b',z:''});eq(base,{Foo:'a',Bar:'v'});eq(patch,{FOO:'b',bar:null,Z:''})",
  ],
  segment: [
    "split_key(key)",
    "key.split('/')",
    "按 / 分段，跳过空段和单点，任何双点段使整个结果为 null，正常返回列表。",
    "eq(split_key('a//./b/'),['a','b']);eq(split_key('../foo'),null);eq(split_key('/..a'),['..a'])",
  ],
  version: [
    "version(value)",
    "value.split('.')",
    "解析可带小写 v 前缀的三段版本，段限 ASCII 数字，返回三个 int 的数组，格式错误返回 null。",
    "eq(version('v2.01.0'),[2,1,0]);for(const v of ['1.2','1.2.０','1.2.-1'])eq(version(v),null)",
  ],
  chunks: [
    "batches(rows, size)",
    "[rows]",
    "任意可迭代输入按 size 顺序分组，保留尾组，返回嵌套列表。size 非正返回空列表。",
    "eq(batches([0,1,2,3,4].values(),2),[[0,1],[2,3],[4]]);eq(batches([],3),[]);eq(batches([1],0),[])",
  ],
  weights: [
    "average(pairs)",
    "0",
    "对 (值,权重) 序列求加权均值，仅计正权重，没有正权重返回 null。",
    "eq(average([[4,2],[1,1],[10,-1]]),3);eq(average([[3,0]]),null);eq(average([]),null)",
  ],
  utf8: [
    "prefix(text, budget)",
    "text.slice(0,budget)",
    "按 UTF-8 字节上限取最长完整字符前缀，非正上限返回空串。",
    "eq(prefix('ab中🦊',5),'ab中');eq(prefix('🦊a',3),'');eq(prefix('abc',-1),'');eq(prefix('é',2),'é')",
  ],
  lines: [
    "lines(text)",
    "text.split('\\n')",
    "支持 CRLF、CR、LF 换行，忽略首尾空白与空行，跳过去除前导空白后以 # 开头的整行。",
    "eq(lines(' a #b\\r #c\\r\\n  d \\n\\n'),['a #b','d']);eq(lines(''),[])",
  ],
  mask: [
    "mask(data)",
    "data",
    "递归复制嵌套对象与列表，所有键 token（忽略大小写）对应的值统一替换为字符串 ***，不能修改输入。",
    "const data={x:[{Token:'v'},2],token:null};eq(mask(data),{x:[{Token:'***'},2],token:'***'});eq(data,{x:[{Token:'v'},2],token:null});eq(mask(4),4)",
  ],
  range: [
    "combine(spans)",
    "spans",
    "合并无序的半开区间数组，相接也合并，忽略起点不小于终点的区间，返回升序数组列表。",
    "eq(combine([[4,6],[1,3],[2,4],[8,9],[8,8],[5,1]]),[[1,6],[8,9]]);eq(combine([]),[])",
  ],
  flags: [
    "flag(value)",
    "Boolean(value)",
    "对字符串去首尾空白并忽略大小写，yes/true/1 返回 true，no/false/0 返回 false，其他包括非字符串返回 null。",
    "eq(flag('  No '),false);eq(flag('1'),true);eq(flag('on'),null);eq(flag(1),null)",
  ],
  priority: [
    "choose(items)",
    "items[0]",
    "输入 (名称,整数优先级) 对，返回最高优先级的名称，并列取第一个，空返回 null。",
    "eq(choose([['b',-2],['c',-1],['a',-1]]),'c');eq(choose([]),null)",
  ],
};
export function source(id) {
  const [signature, expr] = CASES[id];
  return `export function ${signature} {\n  return ${expr};\n}\n`;
}
export const repair = (id) => `修复 ${id}.mjs 的函数，保留签名和导出。${CASES[id][2]}`;
export function grade(id, candidate) {
  const [signature, , , checks] = CASES[id],
    name = signature.split("(")[0];
  return sandboxChecks({ [id + ".mjs"]: candidate }, [
    `import {${name}} from "./${id}.mjs";const eq=assert.deepEqual;${checks}`,
  ])[0].ok;
}
