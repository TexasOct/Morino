# Morino 生产环境内存基线（2027-01-02）

用于后续内存优化的对比基线。数据采集自本机安装的正式版应用 `/Applications/Morino.app`（版本 `0.1.0`，`morino-daemon 0.1.0`）。

> 说明：本机同时运行着开发实例（`target/debug/morino-daemon` + `NshDev.app`，使用 `/tmp/morino-dev-home`），**不计入**下面的生产数据。

## 采样环境

- 时间：2027-01-02 05:19 CST（两次采样间隔 20s）
- 机器：macOS，物理内存 64 GB（`hw.memsize = 68719476736`），页大小 16 KB
- 系统整体内存压力较高：`PhysMem: 62G used (7198M wired, 20G compressor), 1045M unused`；swap `1.7G / 3G`；Load Avg `8.56 / 10.90 / 10.37`
- 生产进程已运行约 2 小时 47 分（supervisor 约 20 小时 47 分）

## 进程内存占用

| 进程 | PID | RSS（采样1 / 采样2） | 物理 Footprint（采样1 / 采样2） | 线程数 | 运行时长 |
| --- | --- | --- | --- | --- | --- |
| `Morino`（GUI 客户端） | 58229 | 1047584 KB / 1054192 KB（≈1.02 GB） | 842 MB / 816 MB | 40 | 2h47m |
| `morino-daemon` | 58218 | 277680 KB / 309600 KB（≈271–302 MB） | 282 MB / 288 MB | 50 | 2h47m |
| `morino-supervisor` | 54432 | 6512 KB / 6880 KB（≈6.5 MB） | 11 MB / 11 MB | 6 | 20h47m |
| **合计（Footprint）** | | | **≈1135 MB / 1115 MB** | 96 | |

`Morino` 的 `%mem` 约 1.6%，`morino-daemon` 约 0.4–0.5%。

## Footprint 分类明细（`footprint -p <pid>`，采样1）

### Morino（GUI，842 MB）

| 分类 | Dirty | Reclaimable | Regions |
| --- | --- | --- | --- |
| Malloc Small | 646 MB | 204 MB | 334 |
| Malloc Large | 120 MB | 0 B | 26 |
| CoreAnimation | 44 MB | 0 B | 299 |
| IOSurface | 7472 KB | 14 MB | 195 |
| Malloc Metadata | 5696 KB | 400 KB | 22 |
| Owned physical footprint (unmapped, graphics) | 3392 KB | 0 B | 22 |

### morino-daemon（282 MB）

| 分类 | Dirty | Reclaimable | Regions |
| --- | --- | --- | --- |
| Malloc Small | 250 MB | 101 MB | 117 |
| Malloc Large | 25 MB | 0 B | 17 |
| Stack | 2976 KB | 0 B | 98 |
| Malloc Metadata | 2304 KB | 1120 KB | 14 |

### morino-supervisor（11 MB）

| 分类 | Dirty | Reclaimable | Regions |
| --- | --- | --- | --- |
| Malloc Small | 5872 KB | 816 KB | 11 |
| Malloc Large | 3728 KB | 0 B | 1 |
| Malloc Metadata | 736 KB | 0 B | 9 |

## 相关数据目录大小（供参考）

- `~/.morino/data/agents`：20 MB
- `~/.morino/data/client`：127 MB
- `~/.morino/data/daemon`：180 KB

## 观察与后续优化关注点

1. **GUI 客户端是最大占用方**：Footprint ~0.8–0.84 GB，其中 Malloc Small 646 MB（204 MB reclaimable）和 Malloc Large 120 MB，另有 44 MB CoreAnimation / 195 个 IOSurface region。RSS（~1.05 GB）明显高于 Footprint，说明存在较多共享/可回收页。优先排查前端/宿主侧的大对象缓存、会话与终端缓冲区、WebView/GPU 资源释放。
2. **daemon 约 280 MB**：Malloc Small 250 MB，其中 101 MB 标记为 reclaimable（分配器保留的空闲内存，可能与历史上峰值有关，可通过 malloc 调优或排查峰值负载缓解）。
3. **线程数**：daemon 50 线程、GUI 40 线程，可结合运行时模型检查是否存在未收敛的线程池/阻塞任务。
4. **两次采样间波动**：GUI Footprint 842 → 816 MB（下降 26 MB），daemon 282 → 288 MB（上升 6 MB），处于运行期正常波动范围；后续对比需在相似负载（相同会话数、终端数、运行时长）下进行。

## 持续追踪（05:19 → 06:09）

间隔约 43 分钟后再次采样，并做了一轮 15s 粒度连续采样（06:02:58–06:09:10）。期间用户会话活跃（GUI %CPU 约 17–35%，daemon 日志有历史读取与命令活动）。

### 关键变化

| 时间 | morino-supervisor | morino-daemon | Morino（GUI） | 备注 |
| --- | --- | --- | --- | --- |
| 05:19 | 11 MB FP / 6.5 MB RSS | 282–288 MB FP / 271–302 MB RSS | 816–842 MB FP / ~1.02 GB RSS | 基线 |
| 06:02 | 12 MB FP / 5.4 MB RSS | 1017 MB FP / 529 MB RSS | 1506 MB FP / ~1.01 GB RSS | 明显抬升 |
| 06:03 | 12 MB FP | 1070 → 604 MB FP | 1541 → 1273 MB FP | 波动 |
| 06:04 | 12 MB FP | 537 MB FP / 446 MB RSS | 1012 MB FP / 935 MB RSS | 回落 |
| 06:05 | 11 MB FP | 716 → 1035 MB FP | 1130 → 1174 MB FP | 再次抬升 |
| 06:06:08 | 11 MB FP | **峰值 1438 MB FP** / 655 MB RSS | 1366 MB FP | 活动峰值 |
| 06:06:54 | 11 MB FP | 359 MB FP / 290 MB RSS | 1002 MB FP / 961 MB RSS | 大幅回落 |
| 06:07–06:08 | 11 MB FP | 359 → 408 MB FP / 290 → 339 MB RSS | 919–1124 MB FP / 946–1009 MB RSS | 趋稳 |
| 06:09 | 11 MB FP / 7.3 MB RSS | **408 MB FP / 340 MB RSS** | **961 MB FP / 976 MB RSS** | 采样结束 |

### 观察

1. **daemon 存在明显的内存尖峰并会回落**：在会话历史读取等活动期间，Footprint 从 ~280 MB 一度冲到 1.0–1.44 GB（Malloc Large 单项 626 MB、Malloc Small 382 MB），活动结束后回落到 ~360–408 MB。回落后的基线（~408 MB）比 05:19 的 ~288 MB 高约 120 MB，说明部分内存/缓存未完全归还或分配器保留。
2. **GUI 客户端长期在 ~0.9–1.5 GB 波动**：Footprint 低点 ~919 MB、高点 ~1541 MB，RSS 基本稳定在 ~0.95–1.16 GB；Malloc Small（~889 MB）和 Malloc Large（~542 MB）是主要构成，未见回落至初始 816 MB 以下。
3. **supervisor 稳定**：Footprint 恒为 11–12 MB，RSS 约 5.4–7.4 MB，无异常增长。
4. **活动关联**：daemon 日志显示历史查询（`queued_payload_bytes=498429`）、`Bounded native history read completed`、会话状态切换等事件与内存尖峰时间吻合；同时存在多条 `Original command failed ... reason="unknown" kind="command"` 错误日志，后续排查可一并关注。
5. **系统整体压力**：06:02 时 `PhysMem: 62G used (6435M wired, 24G compressor), 1482M unused`，swap 使用 1.7G/3G，Load Avg 17.22/15.36/12.19，内存压力高可能加速了部分页回收，导致 Footprint 读数波动较大。

### 优化优先级建议（基于本基线）

1. 排查 daemon 历史读取路径的瞬时大分配（Malloc Large 峰值数百 MB），确认是否可以流式/分块处理并及时释放。
2. 排查 GUI 侧 Malloc Small ~889 MB 与 Malloc Large ~542 MB 的持有者（会话/终端缓冲、WebView、图片/纹理缓存），并确认空闲后是否有回收。
3. 对比优化后指标时，建议记录：同一进程 PID 生命周期内的 Footprint 峰值与空闲稳态值（RSS 与 Footprint 都要记录），以及采样时的会话活动状态。

## 深入分析（根因定位，06:57 更新）

### 1. 直接诱因：历史分页响应过大，且随会话增长

daemon 日志（`~/.morino/logs/daily/run-1798828321025-58218-.../segment-00000001.log`）显示历史分页读取非常频繁且体积很大：

- 全程 40 次 `Bounded native history read completed`，读取的源数据（`source_bytes`）合计 **120.7 MB**，单次最大 **10.6 MB**。
- 对应的 `queued_payload_bytes`（写入 `HistoryStream` 的 JSON 总字节）39 次合计 **249.6 MB**，平均 **6.55 MB**，**31 次 > 1 MB**，最大 **22.24 MB**。
- 序列化膨胀约 **2.0–2.27×**：例如 `source_bytes=4193788 → queued_payload_bytes=8853255`、`11120085 → 22241775`。原因是每条 entry 同时序列化 `meta.raw` 与 `NormalizedMessage`（`blocks` + `raw` + `details`）。
- 约每 10–30 分钟就会发生一次 7–9 MB 的分页加载；22:43:47 一秒钟内连续 4 次（7.88 + 7.88 + 22.24 + 8.41 MB ≈ 46.4 MB）。
- 时间与内存尖峰吻合：06:05（=22:05 UTC）两次 8.85 MB + 4.98 MB 响应之后，06:06:08 采样到 daemon Footprint 峰值 **1438 MB**、GUI **1366 MB**。
- 06:56 再次出现 8.97 MB 响应，06:57 采样时 daemon Footprint 已到 **510 MB**（288 → 408 → 510 MB，回落基线在逐级抬高）。

### 2. 放大链路（代码定位）

**daemon 侧**

- `queued_payload_bytes` 是 `stream.offset`，即整页 JSON 的累计字节（`apps/morino-daemon/src/logging.rs:328-347`）。
- `Writer::send_history_page`（`apps/morino-daemon/src/ipc/control/writer.rs:528-566`）把整页流式切成 64 KiB 片段（`HistoryData::fragment_capacity`，`crates/protocol/src/history_data.rs:23-28`），协议明确声明 **HistoryData 没有逻辑对象字节上限，只限制单帧大小**（`history_data.rs:1-5`）；`send_history_page` 也不检查 `max_chunked_bytes`。writer 队列只限制驻留帧字节 ≤ 24 MiB（`writer.rs:49-61`），不限制总流量。
- 流式期间整页对象与 `HistoryRaw` 值持续驻留；每个 64 KiB 片段还要经过 `HistoryStream::send` 的 payload Vec + `HistoryData::encode` 的 frame Vec 两次拷贝（`writer.rs:136-152`、`history_data.rs:30-42`、`crates/protocol/src/codec.rs:146-158`）。
- 历史页读取没有字节预算（`byte_budget = None`）；`HistoryRaw::compact` 会先序列化 `Value` 为 `String`，可能再 parse/deflate；`Deflate` 序列化时每次解压并解析 `RawValue`（`crates/domain/src/session/history.rs:114-161, 227-249`）。
- 并行的会话详情观察路径会在每个 session 事件上对整个保留窗口做 diff/重新编码（`Replace` 回退），流式活动期间会产生大量临时分配（`WireConversationPatch::between_without_streaming` 克隆整个 `ConversationSnapshot`，`patch.rs:483-492`；`apply` 克隆 `before`，`patch.rs:500-505`）。详情时间线上限 daemon 300 条 / 客户端初始 120 条（`session_detail.rs:43,137`、`details.rs:95`）。

**客户端（Morino GUI）侧**

- `receive_history`（`ui/core/src/ipc/inbound/reader.rs:226-254`）校验 offset 后把每个片段 `extend_from_slice` 追加到 `Vec`，**客户端没有任何字节上限**（只有 `MAX_PENDING = 256` 并发调用，`inbound.rs:20`）；Vec 几何增长，容量最高可达载荷 ~2×。
- `Receipt::decode`（`ui/core/src/ipc/request.rs:382-392`）对整包做 `serde_json::from_slice::<WireQueryResult>`；`WireQueryResult` 是 adjacently tagged enum（`crates/wire/src/catalog/query.rs:343-364`），serde 会先缓冲完整 `value` 再解码；`HistoryRaw` 反序列化还会物化 `Value` 再 `compact` 成 `String`（`crates/domain/src/session/history/raw_json.rs:14-40,74-86`、`history.rs:114-161`），线上 JSON 中的重复内容变成多份内存分配。
- 控制器 `PagedSession`（`plugins/sessions/src/controller/history.rs:111-180`）同时保留 `entries`、`parked`、`display`、`rows: Arc<Vec<TranscriptRow>>`；窗口上限 `MAX_WINDOW_ENTRIES=4096`、`MAX_WINDOW_BYTES=24 MiB`（但估算忽略 `meta.raw`/`message.raw`）、`MIN_WINDOW_ENTRIES=64`（`admission.rs:12`、`history.rs:753-764`）；parked 32 lanes / 64 MiB（`history.rs:753-754,1648-1715`）。
- 每页安装时 `install_older_page` 克隆 `entries`、`parked` 和 incoming 到新 Vec（`history.rs:566-704`，尤其 660-666），`sync_display` 重建 `display`（`history.rs:499-516`），`published_entries` 每次发布再分配一份克隆 Vec（`history.rs:2052-2095`）。
- 之后又拷贝为拥有 `String` 的 DTO 行，缓存于 Rust 侧（`PlainBridgeCache` + `SessionReader.last_rows`），并以全量 `reset` 推给 TSX。

### 3. 其他观察

- 客户端日志记录到两次 `error_code="oversized"`（21:55:56 seq=585、22:43:01 seq=739，`stage="daemon_reply"`），对应 daemon 日志 `Bounded native history read completed | stage="read" cause="oversized"`；说明较老的分页读取会因单条/页过大被拒绝，但拒绝前相关读取/分配是否已发生值得检查。
- 反复出现 `Original command failed ... reason="unknown" kind="command"`（`mark_read` 等），与内存无直接因果，但属于同期异常。
- 06:57 最新采样：supervisor 11 MB FP / 9.1 MB RSS；daemon **510 MB FP / 401 MB RSS**；GUI **874 MB FP / 1.10 GB RSS**；进程已运行 4h25m，daemon %CPU 6.4%、GUI %CPU 24.7%。

### 4. 建议的优化切入点（按预期收益排序）

1. **给历史页加字节预算/上限**：daemon 侧 `send_history_page` 与客户端 `receive_history` 都加总字节上限，页过大时自动拆页或截断，而不是把 9–22 MB JSON 一次性塞进单次响应。
2. **压缩线上格式**：消除 `meta.raw` 与 `NormalizedMessage.raw` 的重复序列化（约 2–2.3× 膨胀），或改二进制/按需字段传输。
3. **客户端避免整包缓冲 + 多次拷贝**：`receive_history` 流式解析或设上限；`HistoryRaw` 延迟解析/共享（`Arc`/`Bytes`）；`PagedSession` 的 `entries`/`parked`/`display`/`rows` 共享引用而不是每页克隆；窗口字节估算计入 raw 字段。
4. **daemon 侧释放与详情路径**：历史页读取加 `byte_budget`，流式结束后及时释放整页对象；会话详情观察改为增量 diff，避免每个事件 `Replace` 克隆整个快照。
5. **验证方式**：优化后用同一套采样命令对比「单次 8–9 MB 历史页触发前后的 Footprint 峰值」与「空闲稳态基线」，并观察 `queued_payload_bytes / source_bytes` 比值。

## 复现命令

```bash
# 进程 RSS / VSZ / 运行时长
ps -axo pid,ppid,rss,vsz,%mem,etime,comm | grep -E '/Applications/Morino.app' | grep -v grep

# 物理 Footprint 及分类明细
footprint -p <pid>

# 系统内存与 swap
sysctl hw.memsize hw.pagesize vm.swapusage
top -l 1 -n 10 -o mem -stats pid,command,mem,cpu,threads

# 线程数
ps -M -p <pid> | tail -n +2 | wc -l
```
