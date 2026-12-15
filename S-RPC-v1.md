# S-RPC/1 协议规范

| 项目 | 值 |
| --- | --- |
| 协议名称 | SSH Remote Procedure Call（S-RPC） |
| 协议版本 | 1 |
| 线格式标识 | `S1` |
| 文档状态 | 规范草案 1，2026-12-15 |
| 规范语言 | 中文。英文摘要和附录 A 为资料性内容 |

[帧格式](#wire) · [连接管理](#link) · [通道管理](#channel) · [流量控制](#flow) · [抽象接口](#api) · [测试向量](#example) · [English](#english) · [Attribution](#attribution)

## 1. 范围与术语

S-RPC/1 在单条已认证的 SSH 终端字节流上承载多个独立的双向逻辑通道。协议定义连接协商、通道复用、数据传输、流量控制、保活和终止。服务发现、SSH 认证、远端服务部署、应用消息编码及事务提交语义由上层或承载层规定。

“必须”和“不得”为强制要求。“应”和“不应”为推荐要求，偏离时需评估互操作性影响。“可以”表示可选行为。本文的长度和偏移均以字节计，时间间隔使用单调时钟。

| 术语 | 定义 |
| --- | --- |
| 客户端 C | 持有终端使用授权、发起连接并分配通道号的一端 |
| 服务端 S | 接受连接、分派通道并管理通道资源的一端 |
| 承载 | 提供有序、可靠、全双工字节流的一次 SSH 终端会话 |
| 连接 | 从 `HELLO` 开始至正常关闭或失效的一次协议实例，以 `link` 标识 |
| 通道 | 连接内独立计序、流控和终止的字节流，以 `(link, channel)` 唯一标识 |
| 终帧 | 使指定通道结束的 `EXIT` 或非零通道上的 `ERROR` |

## 2. 承载与授权

1. 一个承载在同一时刻只允许一个获授权的客户端独占，且只承载一条 S-RPC/1 连接。承载层必须在握手前确认对端已进入协议模式，关闭回显、行编辑和字节转换。协议流中不得插入提示符、日志或人工输入。
2. 连接及通道的权限不得超出本次终端授权。不得通过公开接口、自动化代理或未受信任的子进程转授承载、连接句柄或通道句柄。`link` 和通道号仅用于寻址。
3. 复用同一终端时，客户端必须在存活连接内分配新通道，或继续使用仍然有效的原通道句柄。不得按主机名、路径或数字编号推断原通道的所有权。并发打开请求共享一次握手。
4. 授权撤销后，双方必须停止接受新数据，终止所有通道并释放承载。客户端不得自动附着到另一终端。更换授权主体、目标主机或登录身份必须重新授权并建立新连接。

<a id="wire"></a>

## 3. 帧格式

### 3.1 字节语法

发送帧的语法采用 ABNF 记法。`%x` 表示十六进制字节值。字段之间使用单个 ASCII 冒号。发送方必须以 LF 结束帧。接收方还必须接受 CRLF。

```abnf
frame    = version colon link colon channel colon kind colon n colon body LF
version  = %x53.31
colon    = %x3A
LF       = %x0A
link     = 32(DIGIT / %x61-66)
channel  = uint
kind     = 1*16UPPER
n        = uint
uint     = %x30 / (%x31-39 *DIGIT)
body     = %x2D / base64
base64   = 1*quad / (*quad tail)
quad     = 4b64char
tail     = (2b64char %x3D.3D) / (3b64char %x3D)
b64char  = UPPER / %x61-7A / DIGIT / %x2B / %x2F
UPPER    = %x41-5A
DIGIT    = %x30-39
```

| 字段 | 约束 |
| --- | --- |
| `version` | 固定为 ASCII `S1`。版本不同不得继续协商或自动降级 |
| `link` | 客户端为每次连接独立生成的 128 位随机值，编码为 32 个小写十六进制字符。后续每帧必须携带相同值 |
| `channel` | 无符号 32 位十进制整数。0 保留给连接控制，1 至 4294967295 为数据通道 |
| `kind` | 区分大小写，取值限于第 4、5 节定义的帧类型 |
| `n` | 无符号 64 位十进制整数。按帧类型表示探测号、偏移量或累计确认值，未规定用途时必须为 0 |
| `body` | 空载荷编码为单个 `-`。非空载荷使用标准 Base64 字母表并按需补齐 `=`，未使用的尾位必须为零。禁止空白、换行和非规范编码 |

### 3.2 解码与长度限制

- 单帧含行尾最多 32768 字节。接收方必须在分配载荷缓冲区前限制行长。若尚未收到 LF 且已积累 32768 字节，立即终止连接。
- 一次读取可包含任意数量的完整帧和一个未完成的尾部。接收方必须依次处理完整帧并保留尾部。底层读写边界不具有协议含义。
- `IN`、`OUT`、`ERR` 的解码长度为 1 至协商值 `maxData`。其他帧解码后最多 4096 字节。未指定载荷的帧必须使用 `-`。
- 控制对象必须为无 BOM 的 UTF-8 JSON 对象，禁止重复键。除明确允许的服务参数外，不得包含未定义字段。整数必须以十进制整数形式表示，禁止小数和指数形式。
- 接收方必须检查数字范围及加法溢出。任何计数器均不得回绕。计数空间耗尽时必须在下一次递增前结束相应通道或连接。无法确定帧边界、版本或连接身份时，必须立即停写并关闭承载，不得尝试扫描下一行以恢复同步。

<a id="link"></a>

## 4. 连接管理

### 4.1 控制帧

下表定义通道 0 的帧。除 `ERROR` 外，这些帧不得用于非零通道。

| 类型 | 方向 | `n` | 载荷 | 语义 |
| --- | --- | --- | --- | --- |
| `HELLO` | C → S | 0 | 参数对象 | 客户端首帧，每条连接仅一次 |
| `READY` | S → C | 0 | 参数对象 | 接受连接并确定双方使用的参数 |
| `PING` | 双向 | 探测号 | 空 | 请求确认对端存活 |
| `PONG` | 双向 | 原探测号 | 空 | 应答所收 `PING` |
| `GOAWAY` | C → S | 0 | 空 | 禁止新开通道，开始关闭连接 |
| `BYE` | S → C | 0 | 空 | 所有通道已终止，服务端停止发送 |
| `ERROR` | 双向 | 0 | 错误对象 | 连接级错误，终止整条连接 |

### 4.2 参数协商

`HELLO` 和 `READY` 必须包含下列全部字段。客户端提出上限，服务端逐项选择不大于提议值的正整数。两个方向使用相同参数。`maxData` 不得大于 `window`。参数在连接有效期内不可变更。

| 字段 | 合法范围 | 含义 |
| --- | --- | --- |
| `maxChannels` | 1–16 | 同时占用的非零通道数上限 |
| `window` | 1–262144 | 单通道、单方向允许的未确认数据字节数 |
| `maxData` | 1–16384 | 单个数据帧解码后的最大字节数 |

```json
{"maxChannels":16,"window":262144,"maxData":16384}
```

服务端不能接受提议时必须返回连接级 `ERROR`。客户端收到不合法的 `READY` 时必须终止连接。握手期间，客户端只允许接收 `READY` 或连接级 `ERROR`。任一端不得在握手完成前发送通道帧。

### 4.3 状态与复用

| 当前状态 | 事件 | 后继状态与动作 |
| --- | --- | --- |
| 协商中 | 参数协商成功 | 可用，允许创建通道 |
| 可用 | 最后一个通道结束 | 保持可用，开始空闲计时，控制通道继续工作 |
| 可用 | 发送或收到合法 `OPEN` | 保持可用，停止空闲计时 |
| 可用 | 客户端发出或服务端收到 `GOAWAY` | 关闭中，禁止新建通道，继续处理已有通道及其终帧 |
| 关闭中 | 服务端已释放全部通道 | 服务端发送 `BYE`。客户端收到后正常关闭承载 |
| 任意非终止状态 | 撤销、承载故障或连接级错误 | 已终止，使全部句柄失效，并唤醒挂起的调用 |

握手完成且没有通道时同样开始空闲计时。空闲期间新开通道必须沿用原 `link`，不得重复握手。心跳不刷新空闲期限。有通道仍在使用时，即使长期没有业务输出也不得据此判定连接空闲。

### 4.4 保活与关闭

探测号由发起端从 1 开始逐次递增。每端最多有一个尚未收到应答的探测。收到 `PING` 必须及时回送同号 `PONG`，不受数据窗口限制。只有匹配的 `PONG` 能结束本次探测。双向同时探测时，双方仍须分别应答。

客户端正常关闭时应先排空通道，再发送 `GOAWAY`。服务端收到 `GOAWAY` 后必须取消剩余通道，逐一发送终帧，最后发送 `BYE`。`BYE` 后禁止发送任何帧。授权撤销不等待关闭握手。

<a id="channel"></a>

## 5. 通道管理

### 5.1 通道帧

| 类型 | 方向 | `n` | 载荷 | 语义 |
| --- | --- | --- | --- | --- |
| `OPEN` | C → S | 0 | 打开描述 | 请求新通道 |
| `OPENED` | S → C | 0 | 空 | 通道已建立，可以收发 |
| `IN` | C → S | 输入起始偏移 | 数据 | 发送输入字节 |
| `OUT` | S → C | 返回起始偏移 | 数据 | 发送输出字节 |
| `ERR` | S → C | 返回起始偏移 | 数据 | 发送诊断字节，不改变通道状态 |
| `ACK` | 双向 | 累计确认值 | 空 | 确认反方向已消费的字节 |
| `EOF` | C → S | 输入总长度 | 空 | 结束输入，保留返回方向 |
| `CLOSE` | C → S | 0 | 空 | 取消通道，停止产生新输入 |
| `EXIT` | S → C | 返回总长度 | 退出对象 | 返回方向已排空，正常结束通道 |
| `ERROR` | 双向 | 0 | 错误对象 | 异常终止指定通道 |

### 5.2 创建与寻址

客户端按线上发送顺序从 1 开始连续分配通道号。一个 `OPEN` 只能对应一个通道。每个 `OPEN` 消耗一个编号，包括被拒绝的请求。编号耗尽后不得再次分配，现有通道仍可使用。并发上限只计算未终止的通道，包含打开中、半关闭和取消中的通道。

`OPEN` 载荷必须是一个完整对象，禁止分片。`type` 是必填服务标识，区分大小写，匹配 `^[a-z][a-z0-9._-]{0,63}$`。可选字段 `params` 为服务定义的 JSON 对象，省略时等同于空对象。服务端只允许分派已注册且授权范围内的服务。未知类型或无效参数以通道级 `OPEN_FAILED` 拒绝。协议不赋予标识符或参数任何命令行解释语义。

```json
{"type":"echo"}
```

`OPENED` 仅确认通道资源已经就绪。应用层如需额外协商，应在数据帧内完成。服务端拒绝打开时直接发送通道级 `ERROR`，不得另发 `OPENED` 或 `EXIT`。

### 5.3 状态转换

| 当前状态 | 事件 | 动作 |
| --- | --- | --- |
| 未分配 | `OPEN` | 进入打开中，占用一个名额 |
| 打开中 | `OPENED` | 进入双向可用，两个方向的偏移从 0 开始 |
| 双向可用 | `EOF` | 进入输入已关闭。服务端将已接收输入交付完毕后通知服务输入结束 |
| 打开中、双向可用或输入已关闭 | `CLOSE` | 进入取消中。服务端停止创建或使用该通道的资源 |
| 双向可用、输入已关闭或取消中 | `EXIT` | 校验返回总长度，排空已收到的数据后向调用方报告终止 |
| 任一未终止通道 | `ERROR` | 停止该通道并报告错误，释放资源，不影响其他通道 |

- `EOF` 每通道最多一次，必须排在最后一个 `IN` 之后。半关闭后禁止继续发送 `IN`，仍允许 `OUT`、`ERR`、`ACK`、`CLOSE` 及终帧。无法独立关闭输入的服务必须在其服务约定中声明此限制，收到 `EOF` 时返回 `UNSUPPORTED`。
- `CLOSE` 可以与 `OPENED`、返回数据或自然退出交叉。客户端必须接收在途帧，但不得恢复已取消的通道。服务端必须以 `ERROR`（`CANCELLED`）或已产生的 `EXIT` 结束通道。待取消的通道不允许阻塞其他通道。
- `EXIT` 的载荷为仅含 `code` 的对象，值为有符号 32 位整数。0 表示正常完成，其他取值由服务定义。`EXIT` 不得越过任何先前的 `OUT` 或 `ERR`。客户端必须先交付队列中的输出，再交付终止结果。
- 每方对同一通道最多发送一个终帧。双方同时终止时，以本端首次确定的终止结果为准。已终止编号上的迟到帧必须丢弃，重复 `OPEN` 除外。重复分配、跳号或引用从未分配的通道属于连接级协议错误。

<a id="flow"></a>

## 6. 有序交付与流量控制

每个通道维护两个独立方向。`IN` 使用输入方向计数器，`OUT` 和 `ERR` 按线上顺序共享返回方向计数器。计数只包含解码后的数据字节。帧头、Base64 填充及控制对象不计入偏移。

发送端以 `sent` 表示已发送字节数，以 `acked` 表示对端累计确认值。接收端以 `received` 表示已接收字节数，以 `consumed` 表示已按序消费的字节数。所有计数初值为 0。

```text
0 ≤ acked ≤ sent
0 ≤ consumed ≤ received
available = window - (sent - acked)
1 ≤ L ≤ min(maxData, available)
```

1. 发送长度为 L 的数据帧时，`n = sent`。完成该帧后将 `sent` 增加 L。额度为零时必须暂停该方向的数据发送。
2. 接收端必须验证 `n = received`，并验证 `received + L` 不超过最近已发送的累计确认值加 `window`。校验成功后将 `received` 增加 L。不得跳过缺口、合并重复字节或猜测偏移。
3. 接收方在下游实际消费连续数据后推进 `consumed`，并以 `ACK.n = consumed` 释放额度。发送方只接受 `acked ≤ ACK.n ≤ sent`。相等值无副作用。`ACK` 本身不消耗额度，也不得再次确认。
4. 每当新增消费量达到 `ceil(window / 4)`，或第一批尚未确认的消费已等待 20 ms，以先到者为准，接收端应发送累计确认。不得等到完整应用消息到达才消费超过窗口的消息。确认可合并，但不得倒退。
5. `EOF.n` 和 `EXIT.n` 必须分别等于接收端相应方向的 `received`。确认不代表业务提交、持久化或执行成功。

所有队列必须有界。接收方必须为授予的窗口保留接收能力。慢通道只能暂停自身额度更新。解帧循环不得同步等待业务处理、另一个通道或远端确认。发送调度器必须保证控制帧可前进，并应在有额度的通道间轮转。调度器不得打乱同一通道同一方向的数据顺序，也不得交错两个帧的字节。

## 7. 错误与恢复

### 7.1 错误对象

`ERROR` 的 `code` 为必填字符串，取值见下表。可选 `message` 为简短 UTF-8 字符串，仅供诊断。接收方按 `code` 和通道号处理，不得解析 `message` 决定是否重试。错误对象不得携带凭据、原始终端数据或服务内部堆栈。

```json
{"code":"OPEN_FAILED"}
```

| 错误码 | 作用域 | 触发条件 |
| --- | --- | --- |
| `NEGOTIATION_FAILED` | 连接 | 无法接受握手参数或参数超出允许范围 |
| `PROTOCOL_ERROR` | 连接 | 非法帧类型、方向、通道编号、连接状态或控制对象 |
| `CHANNEL_LIMIT` | 通道 | 新请求超过并发上限 |
| `OPEN_FAILED` | 通道 | 服务不可用、未授权、描述不合法或资源创建失败 |
| `INVALID_STATE` | 通道 | 已知通道的帧不符合当前通道状态 |
| `UNSUPPORTED` | 通道 | 指定服务不支持所请求的操作 |
| `OFFSET_MISMATCH` | 通道 | 数据偏移或最终字节数不符 |
| `FLOW_VIOLATION` | 通道 | 超过协商帧长或窗口，确认倒退或越界 |
| `CANCELLED` | 通道 | 通道已按请求取消 |
| `CHANNEL_TIMEOUT` | 通道 | 通道进度期限届满 |
| `SERVICE_ERROR` | 通道 | 服务在通道建立后异常中止 |

连接级错误终止全部通道。通道级错误只终止指定通道。帧类型和方向合法但不符合已打开通道状态时，优先使用 `INVALID_STATE`。仅在仍能确认对端处于协议模式且帧边界可信时，才可发送连接级 `ERROR`。畸形帧、非法 Base64、超出物理帧长、错误版本、错误 `link`、授权撤销或承载中断均须直接停写。收到错误帧不得再以错误帧应答。

### 7.2 时限

下列数值为推荐默认值，不在线上协商。握手时限从发出 `HELLO` 起算，不包含认证时间。

| 计时条件 | 默认时限 | 期限届满后的动作 |
| --- | --- | --- |
| 等待 `READY` | 10 秒 | 终止连接 |
| 等待 `OPENED` | 10 秒 | 发送 `CLOSE`，隔离该通道 |
| 未收到合法帧且没有挂起探测 | 10 秒 | 发出一次 `PING` |
| 等待匹配的 `PONG` | 30 秒 | 报告连接丢失，唤醒全部等待者并停写 |
| 有待发数据、窗口耗尽且累计确认无进展 | 30 秒 | 终止该通道，报告 `CHANNEL_TIMEOUT` |
| `CLOSE` 后等待终帧 | 5 秒 | 保持隔离并占用名额，直至终帧到达或连接释放 |
| 零通道空闲 | 600 秒 | 客户端发出 `GOAWAY` |
| `GOAWAY` 后等待 `BYE` | 5 秒 | 关闭承载，报告非正常结束 |

### 7.3 交付边界

承载 EOF 与通道 `EOF` 帧具有不同语义。正常关闭握手前发生承载 EOF、无法完成帧写入或半帧超时，必须使整条连接失效。任何端点均不得把部分帧转交给服务。

新连接必须使用新的 `link`，从初始偏移重新建通道。原连接上的确认值、待发送队列及请求关联关系不得迁入新连接。若请求可能已到达而未取得业务结果，调用方必须将结果视为未知。非幂等请求不得自动重放。需要断点续传的服务必须自行校验对象版本、已提交位置和内容完整性。

<a id="api"></a>

## 8. 抽象接口

以下接口规定可观察行为。具体语言绑定可以选择同步、异步或事件形式。`deadline` 为本地单调时钟上的绝对截止时间，不写入帧。`Link` 和 `Channel` 均为不可跨授权转移的本地句柄。

| 接口 | 成功返回 | 约束 |
| --- | --- | --- |
| `connect(transport, limits, deadline)` | `Link` | 接管已授权承载，完成一次握手，保存协商参数 |
| `link.open(spec, deadline)` | `Channel` | 发出一个完整 `OPEN`，收到对应 `OPENED` 后返回 |
| `channel.send(bytes, deadline)` | `endOffset` | 串行分片写入，返回输入方向的下一字节偏移。空输入不发帧 |
| `channel.recv(maxBytes, deadline)` | `Data(stream, bytes)` 或 `Exit(code)` | `maxBytes > 0`。每次返回 1 至 `maxBytes` 字节，保留 `OUT` 或 `ERR` 来源，禁止跨来源合并 |
| `channel.finishInput(deadline)` | 完成 | 排空已接受的输入并发出一次 `EOF`，此后拒绝新输入，允许继续接收 |
| `channel.close(deadline)` | 终止结果 | 取消该通道并等待终帧。不得隐式关闭连接或其他通道 |
| `link.shutdown(deadline)` | 完成 | 禁止新建通道，执行连接关闭握手，释放承载 |

同一通道允许并发收发。同一方向的多个调用必须串行化。`finishInput`、`close` 和 `shutdown` 重复调用不得重复发帧。等待超时不得隐式重建连接。接口错误应携带作用域、错误码和适用的通道号。

| 仅限本地的结果 | 含义 |
| --- | --- |
| `NO_DATA` | 本次等待到期，没有可交付的数据或终帧。通道仍有效，未完成帧继续保留 |
| `DEADLINE_EXCEEDED` | 请求尚未发出或未取得所需资源即到期 |
| `OUTCOME_UNKNOWN` | 已经或可能已经发出部分请求，无法判定业务结果。禁止从头自动重发 |
| `LINK_LOST` | 承载失效，所有相关句柄不可再用 |
| `REVOKED` | 授权已被撤销，禁止继续访问 |

本地结果不得编码为 `ERROR` 帧。若 `send` 在完整帧之间到期且已有部分数据发出，应取消该通道；若停在帧内且无法完成写入，按第 7.3 节处理整条连接。

## 9. 一致性要求

实现声明支持 S-RPC/1 时，必须满足其角色适用的全部强制要求。互操作测试至少应覆盖以下条件。

| 测试条件 | 预期结果 |
| --- | --- |
| 逐字节输入、多帧合并、字段跨读取边界 | 与完整帧顺序输入产生相同的载荷和状态迁移 |
| 某一通道窗口为零 | 其他通道及心跳仍可前进，该方向未确认量不再增加 |
| 输入半关闭后仍有输出 | 输出和诊断按序交付，终止结果最后交付 |
| 取消与打开、自然退出交叉 | 终止结果只交付一次，无额外通道或连接被关闭 |
| 全部通道退出后在空闲期内重开 | 原承载、原 `link`、新通道号，无重复握手 |
| 重复数据偏移、确认越界、终帧总长度不符 | 仅终止受影响通道 |
| 版本错误、旧连接帧、超长行或承载意外 EOF | 整条连接失效，不重放、不切换协议 |
| 撤销授权时存在挂起调用 | 立即停止收发，等待者得到终止通知，旧句柄无法复用 |

<a id="example"></a>

## 附录 A　互操作测试向量（资料性）

本例使用测试服务 `echo`。该服务按原顺序返回输入，收到 `EOF` 后排空并以 0 退出。生产实现无须提供该服务。固定连接标识仅用于测试。行首 `C ` 和 `S ` 表示发送方，不在线上传输。每行末尾隐含一个 LF。

双方协商 `maxChannels=2`、`window=8`、`maxData=4`。通道 1 耗尽输入窗口，通道 2 在通道 1 获得新额度前完成收发。两者结束后，客户端在原连接上建立通道 3。

```text
C S1:0123456789abcdef0123456789abcdef:0:HELLO:0:eyJtYXhDaGFubmVscyI6Miwid2luZG93Ijo4LCJtYXhEYXRhIjo0fQ==
S S1:0123456789abcdef0123456789abcdef:0:READY:0:eyJtYXhDaGFubmVscyI6Miwid2luZG93Ijo4LCJtYXhEYXRhIjo0fQ==
C S1:0123456789abcdef0123456789abcdef:1:OPEN:0:eyJ0eXBlIjoiZWNobyJ9
S S1:0123456789abcdef0123456789abcdef:1:OPENED:0:-
C S1:0123456789abcdef0123456789abcdef:1:IN:0:YWJjZA==
C S1:0123456789abcdef0123456789abcdef:1:IN:4:ZWZnaA==
C S1:0123456789abcdef0123456789abcdef:2:OPEN:0:eyJ0eXBlIjoiZWNobyJ9
S S1:0123456789abcdef0123456789abcdef:2:OPENED:0:-
C S1:0123456789abcdef0123456789abcdef:2:IN:0:eHk=
C S1:0123456789abcdef0123456789abcdef:2:EOF:2:-
S S1:0123456789abcdef0123456789abcdef:2:ACK:2:-
S S1:0123456789abcdef0123456789abcdef:2:OUT:0:eHk=
C S1:0123456789abcdef0123456789abcdef:2:ACK:2:-
S S1:0123456789abcdef0123456789abcdef:2:EXIT:2:eyJjb2RlIjowfQ==
S S1:0123456789abcdef0123456789abcdef:1:ACK:8:-
S S1:0123456789abcdef0123456789abcdef:1:OUT:0:YWJjZA==
S S1:0123456789abcdef0123456789abcdef:1:OUT:4:ZWZnaA==
C S1:0123456789abcdef0123456789abcdef:1:ACK:8:-
C S1:0123456789abcdef0123456789abcdef:1:IN:8:aWo=
C S1:0123456789abcdef0123456789abcdef:1:EOF:10:-
S S1:0123456789abcdef0123456789abcdef:1:ACK:10:-
S S1:0123456789abcdef0123456789abcdef:1:OUT:8:aWo=
C S1:0123456789abcdef0123456789abcdef:1:ACK:10:-
S S1:0123456789abcdef0123456789abcdef:1:EXIT:10:eyJjb2RlIjowfQ==
C S1:0123456789abcdef0123456789abcdef:0:PING:1:-
S S1:0123456789abcdef0123456789abcdef:0:PONG:1:-
C S1:0123456789abcdef0123456789abcdef:3:OPEN:0:eyJ0eXBlIjoiZWNobyJ9
S S1:0123456789abcdef0123456789abcdef:3:OPENED:0:-
C S1:0123456789abcdef0123456789abcdef:3:EOF:0:-
S S1:0123456789abcdef0123456789abcdef:3:EXIT:0:eyJjb2RlIjowfQ==
C S1:0123456789abcdef0123456789abcdef:0:GOAWAY:0:-
S S1:0123456789abcdef0123456789abcdef:0:BYE:0:-
```

期望结果为通道 1 返回 `abcdefghij`，通道 2 返回 `xy`，通道 3 返回空流。整个序列只出现一次握手和一次连接关闭。

<a id="english"></a>

## English abstract (informative)

S-RPC/1 multiplexes independent, ordered, full-duplex channels over a single authorized SSH terminal stream. The client and server negotiate channel count, per-direction receive windows and maximum frame payload once. Channel zero carries connection control. The connection ID and a monotonically allocated channel number identify each channel. Closing the last channel leaves the connection available for reuse until its idle deadline.

Data offsets and cumulative acknowledgements count decoded bytes. Input half-close preserves output delivery. An acknowledgement confirms consumption of bytes and carries no application commit guarantee. A failed transport invalidates all handles and prohibits automatic replay of non-idempotent requests. The Chinese clauses define conformance. Appendix A provides a complete wire test vector.

## Attribution

**协议作者 · Author**　wendeL

如需在论文或技术报告中引用 S-RPC/1 协议规范草案 1，请使用以下 BibTeX 条目。

Please use the following BibTeX entry to cite Draft 1 of the S-RPC/1 specification in a paper or technical report.

```bibtex
@misc{srpc-v1-draft1,
  author = {wendeL},
  title  = {{S-RPC/1}: {SSH} Remote Procedure Call Protocol Specification, Draft 1},
  year   = {2026},
  note   = {https://github.com/wendeliu/tmux-portfolio/blob/main/S-RPC-v1.md}
}
```
