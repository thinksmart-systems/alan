"""Small synthetic repairs. Never mount assertions or reference implementations."""

# signature, initial faulty expression, contract, hidden assertions
CASES = {
    "backoff": (
        "backoff(n, cap)",
        "2**n",
        "第 n 次重试等待 2 的 n 次方秒，n 为非负整数，结果最多 cap，须支持很大的 n 而不构造巨型整数。",
        "backoff(0,7)==1 and backoff(3,5)==5 and backoff(10000,10)==10 and backoff(1,0)==0",
    ),
    "deadline": (
        "remaining(limit, elapsed)",
        "limit-elapsed",
        "余量下限为0，limit 为 None 表示无限并返回 None，负 elapsed 按零算。",
        "remaining(None,3) is None and remaining(5,7)==0 and remaining(7,-3)==7 and remaining(3,2)==1",
    ),
    "dedup": (
        "unique(ids)",
        "list(set(ids))",
        "过滤 None，按首次出现顺序去重返回列表，保留零和空字符串，输入可能是迭代器。",
        "unique(iter([4,0,4,'',None,2,'']))==[4,0,'',2] and unique([])==[]",
    ),
    "cursor": (
        "page(rows, cursor, count)",
        "rows[:count]",
        "rows 是递增整数列表，返回严格大于 cursor 的前 count 项，cursor 为 None 从头开始，count 非正返回空列表。",
        "page([1,4,6],4,2)==[6] and page([1,4],2,1)==[4] and page([0],None,1)==[0] and page([1,2],0,-1)==[]",
    ),
    "usage": (
        "uncached(total, hit)",
        "total-hit",
        "返回未命中的数量，hit 为 None 或负数视为0，返回值在0和非负整数 total 之间。",
        "uncached(3,None)==3 and uncached(2,4)==0 and uncached(6,-1)==6 and uncached(5,1)==4",
    ),
    "receipt": (
        "committed(events)",
        "list(events)",
        "events 是 (id,status) 对。按 id 首次出现顺序返回最终状态为 ok 的 id 列表。",
        "committed([(2,'err'),(1,'ok'),(2,'ok'),(7,'ok'),(7,'err')])==[2,1] and committed([])==[]",
    ),
    "routes": (
        "resolve(routes, name)",
        "routes.get(name)",
        "按忽略大小写和首尾空白的键查表，首个匹配胜出，未匹配回退到原表 '*' 的值或 None。",
        "resolve({' X ':0,'x':9,'*':1},' x')==0 and resolve({'*':2},'no')==2 and resolve({},'z') is None",
    ),
    "httpmerge": (
        "merge(base, patch)",
        "base | patch",
        "合并 HTTP 头，键忽略大小写并输出小写，patch 中 None 表示删除，不能修改输入。",
        "merge(base:={'Foo':'a','Bar':'v'},patch:={'FOO':'b','bar':None,'Z':''})=={'foo':'b','z':''}"
        " and base=={'Foo':'a','Bar':'v'} and patch=={'FOO':'b','bar':None,'Z':''}",
    ),
    "segment": (
        "split_key(key)",
        "key.split('/')",
        "按 / 分段，跳过空段和单点，任何双点段使整个结果为 None，正常返回列表。",
        "split_key('a//./b/')==['a','b'] and split_key('../foo') is None and split_key('/..a')==['..a']",
    ),
    "version": (
        "version(value)",
        "value.split('.')",
        "解析可带小写 v 前缀的三段版本，段限 ASCII 数字，返回三个 int 的元组，格式错误返回 None。",
        "version('v2.01.0')==(2,1,0) and version('1.2') is None and version('1.2.０') is None and version('1.2.-1') is None",
    ),
    "chunks": (
        "batches(rows, size)",
        "[rows]",
        "任意可迭代输入按 size 顺序分组，保留尾组，返回嵌套列表。size 非正返回空列表。",
        "batches(iter(range(5)),2)==[[0,1],[2,3],[4]] and batches([],3)==[] and batches([1],0)==[]",
    ),
    "weights": (
        "average(pairs)",
        "0",
        "对 (值,权重) 序列求加权均值，仅计正权重，没有正权重返回 None。",
        "average([(4,2),(1,1),(10,-1)])==3 and average([(3,0)]) is None and average([]) is None",
    ),
    "utf8": (
        "prefix(text, budget)",
        "text[:budget]",
        "按 UTF-8 字节上限取最长完整字符前缀，非正上限返回空串。",
        "prefix('ab中🦊',5)=='ab中' and prefix('🦊a',3)=='' and prefix('abc',-1)=='' and prefix('é',2)=='é'",
    ),
    "lines": (
        "lines(text)",
        "text.split('\\n')",
        "支持 CRLF、CR、LF 换行，忽略首尾空白与空行，跳过去除前导空白后以 # 开头的整行。",
        "lines(' a #b\\r #c\\r\\n  d \\n\\n')==['a #b','d'] and lines('')==[]",
    ),
    "mask": (
        "mask(data)",
        "data",
        "递归复制嵌套字典与列表，所有键 token（忽略大小写）对应的值统一替换为字符串 ***，不能修改输入。",
        "mask(data:={'x':[{'Token':'v'},2],'token':None})=={'x':[{'Token':'***'},2],'token':'***'}"
        " and data=={'x':[{'Token':'v'},2],'token':None} and mask(4)==4",
    ),
    "range": (
        "combine(spans)",
        "spans",
        "合并无序的半开区间元组，相接也合并，忽略起点不小于终点的区间，返回升序元组列表。",
        "combine([(4,6),(1,3),(2,4),(8,9),(8,8),(5,1)])==[(1,6),(8,9)] and combine([])==[]",
    ),
    "flags": (
        "flag(value)",
        "bool(value)",
        "对字符串去首尾空白并忽略大小写，yes/true/1 返回 True，no/false/0 返回 False，其他包括非字符串返回 None。",
        "flag('  No ') is False and flag('1') is True and flag('on') is None and flag(1) is None",
    ),
    "priority": (
        "choose(items)",
        "items[0]",
        "输入 (名称,整数优先级) 对，返回最高优先级的名称，并列取第一个，空返回 None。",
        "choose([('b',-2),('c',-1),('a',-1)])=='c' and choose([]) is None",
    ),
}


def source(case):
    signature, faulty, *_ = CASES[case]
    return f"def {signature}:\n    return {faulty}\n"


def repair(case):
    return f"修复 {case}.py 的函数，保留签名。{CASES[case][2]}"


def grade(case, candidate):
    from engineering_grade import sandbox_checks

    name = CASES[case][0].split("(")[0]
    test = f"from {case} import {name}\nassert {CASES[case][3]}"
    return sandbox_checks({case + ".py": candidate}, [test])[0]["ok"]
