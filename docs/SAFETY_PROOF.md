# 微内核安全性证明

> 对象：本仓库 `kernel/`（Rust，x86-64 长模式，GRUB/Multiboot2 引导，加载 `init.elf` 进用户态）
> 配套产物：`proof/model_check.py`（有界模型检验）、`scripts/run_test.sh`（运行级测试）、串口日志
> 版本：2026-11-22

---

## 0. 先说清楚"证明安全"能证明到什么

"安全"不是一个可判定的原子命题。本文把"安全"拆成 **5 条可形式化陈述的性质**，然后用三类互相独立的证据支撑：

| 证据 | 形式 | 覆盖 | 强度 |
|---|---|---|---|
| **人工归纳证明**（§2–§3） | 对抽象状态机的不动点/不变量归纳 | 全部状态、全部转移（无界） | 数学证明，但依赖人对代码↔模型的对应（§4 给映射表） |
| **有界模型检验**（§5） | BFS 穷举可达状态 | 有界（3 进程/2 端点/深度 12，76648 状态） | 机器穷举，无遗漏（在界内）；界外不保证 |
| **运行时测试**（§6） | QEMU 真机执行 | 具体实例 | 反例检测：只能证明"没在这些用例上出错" |

**必须明确的边界**：这不是 Coq/Isabelle 的机器验证（没有把内核语义嵌进证明助手），因此"证明"的可靠性最终落在 §1.1 的信任基和 §4 的代码对应表上。任何宣称"用数学证明了一个内核绝对安全"的说法都是不成立的，本文给出的是**在上述模型与假设下的定理，加上对假设本身的审计**。

---

## 1. 系统模型

### 1.1 信任基（Assumptions）

**A1（分页语义）** CPU 严格按 Intel SDM Vol.3 §4.6 的四级页表规则翻译。关键规则：CPL=3 访问某虚拟地址时，**路径上每一级页表项（PML4E→PDPTE→PDE→PTE）的 U/S 位都必须为 1**，否则触发 #PF；任一层的 P=0 也触发 #PF。
**A2（特权级）** CPL=3 执行 `cli/hlt/lgdt/lidt/mov cr3/invlpg/out/in` 等特权指令触发 #GP；`int n` 的目标门 DPL < CPL 时触发 #GP（SDM §6.4.2）。
**A3（单核顺序执行）** 系统只在单逻辑核上运行，无 SMP。这是本证明**最关键**的假设：它让"内核临界区原子性"（引理 L0）成立。
**A4（无 DMA / 无恶意设备）** 无总线主控设备可绕过 MMU 写内存。
**A5（编译器正确性）** rustc/LLVM 对 `unsafe` 代码的生成保持源码语义（不引入额外 UB），且 `x86_64-unknown-none` 目标下 `asm!` 块语义如文档所声明。
**A6（引导期完整性）** GRUB 按 Multiboot2 规范把 `kernel.elf` 与 `init.elf` 装入内存并传递正确的信息结构；引导期（开启分页前）不与攻击者共存。

> 其中 A3 直接决定了证明是否成立：若允许两个核同时进入 `sys_send`，§2 的 I3/I5 会被破坏（两个核可能同时把同一端点登记为 sender）。**本内核的并发安全等于 A3 + L0。**

### 1.2 抽象状态

内核状态建模为六元组

```
S = (Π, CS, Ε, Φ, Σ, Λ)
```

- `Π : Pid ⇀ {Runnable, BlockedSend(ep), BlockedRecv(ep), Exited}` — 进程状态；未分配为 ⊥。
- `CS : Pid → (Slot → Cap ⇀ (Endpoint × Rights))`，`Slot = {0..7}`，`Rights ⊆ {SEND, RECV, GRANT}`，非空。
- `Ε : Endpoint → (sender? , receiver? , msg?)`，三者中 `sender?` 与 `receiver?` 至多一个非空，`msg?` 与 `sender?` 同生共死。
- `Φ : Frame → {Kernel} ∪ Pid` — 物理帧所有权（帧分配器保证单射）。
- `Σ : Pid → (VA ⇀ (PA × Flags))` — 每进程页表；`Flags = {P, W, U, NX}`。
- `Λ` — 事件序列（用于 I6 的"至多一次"性质）。

**良构性 WF(S)**：所有 pid 在 `Π` 中有定义；`CS(p)` 的每个槽要么 ⊥ 要么是合法 `(ep, r≠0)`；`Σ(p)` 的页表帧 ∈ Φ⁻¹(Kernel)。

### 1.3 转移关系

用户态只能通过 `int 0x80` 进入内核（A2：其余门 DPL=0）。系统调用编号与实现：

| nr | 名称 | 前置条件（守卫） | 效果 |
|---|---|---|---|
| 1 | SEND(slot, ptr) | `CS(p)[slot]` 存在且 `rights ⊇ SEND`；`ptr ∈ W_p`（用户窗口，I7） | 见 §1.4 |
| 2 | RECV(slot, buf) | 同上，`rights ⊇ RECV`；`buf ∈ W_p` | 见 §1.4 |
| 3 | YIELD | — | 重新调度，无状态变化 |
| 4 | EXIT(code) | — | `Π(p) := Exited`，清理其在 `Ε` 中的登记 |
| 5 | DEBUG_WRITE(ptr,len) | `ptr ∈ W_p`，`len ≤ 512` | 串口输出（无内核状态变化） |
| 6 | GETPID | — | 返回 `p` |
| 7 | GRANT(slot, tgt, dst, r) | `CS(p)[slot].rights ⊇ GRANT`；`tgt` 活跃；`CS(tgt)[dst] = ⊥` | `CS(tgt)[dst] := (obj, r ∩ r_src)`（同对象、更窄权限） |
| 8 | PORT_IN(slot, port, size) | `CS(p)[slot]` 是 `IoPort(lo,len)` 且 `rights ⊇ IN`；`[port,port+size) ⊆ [lo,lo+len)`；`size ∈ {1,2,4}` | 内核代执行 `in`，返回读到的值 |
| 9 | PORT_OUT(slot, port, size, v) | 同上，`rights ⊇ OUT` | 内核代执行 `out` |
| 10 | MAP_DEVICE(slot, va) | `CS(p)[slot]` 是 `Mem(pa,len)` 且 `rights ⊇ MAP_R`；`va` 4KiB 对齐、`va ∈ [0x4010_0000, USER_END-0x1000)`、`va+len` 不越界、目标页未映射 | 在 `Σ(p)` 建 4K 页：`P|U|NX|PCD|PWT`，`rights ⊇ MAP_W` 时加 `W`；返回 `va` |
| 11 | IRQ_WAIT(slot) | `CS(p)[slot]` 是 `Irq(l)` 且 `rights ⊇ WAIT` | 有锁存事件则立即消费；否则登记为该线唯一等待者、放行该线、阻塞（`BlockedIrq`） |
| 12 | IRQ_ACK(slot) | `CS(p)[slot]` 是 `Irq(l)` 且 `rights ⊇ ACK` | 清锁存位并重新放行该线（Armed），供下一次 WAIT 使用 |

**内核内部转移**：定时器中断（100 Hz）在 `iretq` 边界触发抢占（`pick_next`）；异常（#PF/#GP）对 `from_user` 的进程置 `Exited(-1)`。

### 1.4 IPC 转移的三种情形（与 `syscall.rs` 一一对应）

`sys_send(p, slot, ptr)`，令 `e = CS(p)[slot].ep`，`Ε(e) = (s, r, m)`：

```
① r ≠ ⊥            （接收方已在等待）
     m' := read_p(ptr);  write_r(CS[r].blocked_buf, m')
     Π(r) := Runnable,  Ε(e) := (⊥,⊥,⊥),  Λ := Λ·(m', p, r, e)
② s ≠ ⊥ ∧ r = ⊥    （已有挂起发送者）→ 返回 E_BUSY，状态不变
③ s = ⊥ ∧ r = ⊥    （无人）→ Ε(e) := (p, ⊥, m'),  Π(p) := BlockedSend(e)
```

`sys_recv(p, slot, buf)` 对称：

```
① s ≠ ⊥  →  write_p(buf, m);  Ε(e) := (⊥,⊥,⊥);  Π(s) := Runnable;  返回 s
② r ≠ ⊥  →  E_BUSY，状态不变
③ 否则   →  Ε(e) := (⊥, p, ⊥);  Π(p) := BlockedRecv(e); 记录 blocked_buf := buf
```

注意情形①的两个方向都做了**跨地址空间拷贝**（发送方路径写接收方缓冲区时必须临时切到接收方 CR3，见 `proc::copy_to_user_in`），这是隔离性能够成立而消息仍能送达的关键。

### 1.5 安全性质的形式定义

- **D1 内存隔离** `Iso(S)`：`∀p≠q, ∀va. (va ∈ dom Σ(p) ∧ U(Σ(p)(va)) ∧ va ∉ W_p) → Σ(p)(va).PA ∉ Φ⁻¹(q)`，且 `∀p. W_p ∩ Φ⁻¹(Kernel) = ∅`。
- **D2 无权限放大** `NoAmp(S)`：`∀p,slot. CS(p)[slot].rights ⊆ Rights₀(p)`，其中 `Rights₀` 是初始授权，且任何 `GRANT` 产生的权限 ⊆ 其来源能力权限。
- **D3 IPC 机密性** `Conf(S)`：消息 `m` 被写入 `p` 的地址空间 ⟹ `p` 曾以 `(e, ⊇RECV)` 能力在 `e` 上阻塞。
- **D4 IPC 完整性** `Integ(S)`：`∀m ∈ Λ. |{投递事件}| = 1`，且 `m` 由持有 `(e, ⊇SEND)` 的进程产生。
- **D5 无丢失唤醒** `NoLostWake(S)`：若在时刻 `t` 有 `Π(p)=BlockedSend(e)`，且之后某进程以 `(e,⊇RECV)` 调用 RECV，则该调用返回前 `p` 必被置 Runnable 并收到返回码。

---

## 2. 不变量及其归纳证明

### 引理 L0（内核原子性）

**陈述**：任一系统调用处理或中断处理在其执行期间，不存在另一个内核执行流的交错。

**证明**：中断门（`set_gate` 中 `0x8E` 标志，bit8=0）在跳转时自动清 IF；`int 0x80` 门同为中断门且 `DPL=3`（`arch.rs:225`），进入内核时 IF 已清。内核代码中唯一的 `sti` 在 `proc.rs:315`，位于 `iretq` 返回用户态之前，且其后到 `iretq` 之间不执行任何内核逻辑；`IrqGuard::drop` 只在保存的 IF=1 时恢复 IF，而内核态所有 `kprint` 调用点的 IF=0（审计：`main.rs` 引导期、`syscall` 处理路径、异常处理路径均未开中断）。由 A3（单核），任一时刻只有一个执行流在内核 → 无交错。∎

L0 是把 §1.4 的转移当作**原子动作**的前提。

### I1 能力类型良构

**陈述**：`∀p,slot. CS(p)[slot]=⊥ ∨ (ep ∈ dom Ε ∧ rights ≠ 0 ∧ rights ⊆ {S,R,G})`。

- **初始**：`spawn` 只从静态能力表写入，表项为 `(0, S|G), (1, R)` 与 `(0, R), (1, S)`，均满足。
- **保持**：唯一写 `CS` 的转移是 `GRANT`（`syscall.rs:170`），其构造 `Cap{ kind: Endpoint(cap.endpoint_id()), rights: (rights as u8) & cap.rights }`，`ep` 复制自源能力，`rights` 是掩码结果；`new_rights == 0` 时被拒绝。∎

### I2 能力溯源（不可伪造）

**陈述**：每个能力存在一条有限授权链 `c₀ → c₁ → … → cₙ`，`c₀` 由 `spawn` 产生，且 `rights(cᵢ₊₁) ⊆ rights(cᵢ)`。

- **初始**：`spawn` 阶段链长为 0。
- **保持**：`GRANT` 是唯一新增能力的转移；`rights_new = rights_req ∩ rights_src ⊆ rights_src`，链延长一环。
- **关键**：用户无法"构造"能力——`int 0x80` 的参数是整数，内核把参数当作**槽号索引**（`cap_for` → `lookup(slot, need)`），参数永远不能被解释为 `(ep, rights)` 结构；`slot ≥ 8` 返回 ⊥。∎

### I3 端点互斥

**陈述**：`∀e. ¬(Ε(e).sender ≠ ⊥ ∧ Ε(e).receiver ≠ ⊥)`。

- **初始**：所有端点三元组全 ⊥。
- **保持**（由 L0 保证转移原子）：
  - `send` 情形①：要求 `r≠⊥`，且代码先写 `ep.receiver_pid = 0` 再投递，结果 `(⊥,⊥,⊥)`；情形③要求 `s=⊥ ∧ r=⊥`，结果 `(p,⊥,m)`。
  - `recv` 情形①：要求 `s≠⊥`，先 `ep.sender_pid = 0`，结果 `(⊥,⊥,⊥)`；情形③要求两者皆 ⊥，结果 `(⊥,p,⊥)`。
  - `send` 情形②/`recv` 情形②：状态不变。
  - `exit`：清除该 pid 在两个端点上的登记，只会减少非⊥分量。
  每种情形的不动点都满足互斥。∎

### I4 阻塞状态一致

**陈述**：`Π(p)=BlockedSend(e) → Ε(e).sender=p ∧ Ε(e).msg=Π(p).pending`；`Π(p)=BlockedRecv(e) → Ε(e).receiver=p`；`Π(p)∈{R,Exited} → p 不在任何端点上`。

- **初始**：无阻塞进程。
- **保持**：`send` 情形③与 `recv` 情形③同时设置 `Π` 与 `Ε`，二者在同一原子转移内完成（L0）；情形①②的唤醒同时把 `Ε` 清空并把对端置 Runnable；`exit` 同时清 `Ε` 与置 `Exited`。由于单一转移内两者同改，任意中间态不可观测（L0），状态间不存在不一致窗口。∎

### I5 至多一次投递（消息守恒）

**陈述**：`∀m. |{投递 m 的事件}| ≤ 1`，且 `m` 只被投递给"声明过接收缓冲"的进程。

- **初始**：`Λ` 为空。
- **保持**：投递只发生在 `send` 情形①与 `recv` 情形①，二者都在同一原子转移内把 `Ε(e).msg` 置 ⊥ 并清空 sender 登记。因此同一条 `m` 不可能被第二次读取：情形①/① 的守卫要求 `sender ≠ ⊥`，而投递后 `sender = ⊥`。`m` 的载荷由 `copy_from_user`（发送方自己的地址空间）产生，只存在于内核端点对象或寄存器级拷贝中，不会被回写到发送方。∎

### I6 用户指针窗口

**陈述**：内核经 `copy_from_user`/`copy_to_user` 读写的每个用户地址 `a` 满足 `USER_BASE ≤ a < USER_END` 且 `a+len ≤ USER_END`。

- **证明**：`proc::user_ptr_ok(ptr, len)` 检查 `ptr ≥ 0x4000_0000` 且 `checked_add(len) ≤ 0x4040_0000`（溢出返回 false），`copy_from_user`/`copy_to_user` 开头即调用它，失败返回 false，调用方转 `E_INVAL`。所有用户指针入口（SEND 的 `ptr`、RECV 的 `buf`、DEBUG_WRITE 的 `ptr`、RECV 记录的 `blocked_buf`）都过这道检查。∎

### I7 地址空间分离

**陈述**：`∀p≠q. Φ⁻¹(p) ∩ Φ⁻¹(q) = ∅`，且 `Σ(p)` 中 U=1 的最终页只映射 `Φ⁻¹(p)` 的帧，且 `USER_BASE..USER_END` 之外的 U=1 映射不存在。

- **初始（帧单射）**：`frame::alloc` 从空闲位图取帧后立即置位（`frame.rs`），从未把同一帧返回两次；`new_address_space` 每次新分配 PML4/PDPT/PD 并私有。
- **保持**：`elf::load` 只往 `p` 自己的页表写（`map_window` 在 `p` 的 PML4 上 `walk_create`），帧来源为 `alloc()`，与其它进程不共享；`new_address_space` 对内核 PDPT 做**整表拷贝**而非共享指针，此后各进程页表互不影响。
- **U 位**：内核 1 GiB 恒等映射在 PDPTE 层用 1 GiB 页（PS=1, U=0），故 `va < 1 GiB` 的用户访问在第一层即失败；`USER_BASE` 落在 PDPT 索引 1（1 GiB..2 GiB），其下 PD 仅覆盖 `0x4000_0000/0x4020_0000` 两个 2 MiB 条目（PD 项 U=1），PTE 仅对实际装入的页置 U=1，其余为 ⊥ → #PF。∎

### I8 W^X

**陈述**：不存在同时 `W=1 ∧ NX=0` 的映射。

- **证明**：`paging::merge_flags` 在两段 `PT_LOAD` 落到同一页时合并标志，合并规则为 `if writable && !exec { W }` 与 `if !exec { NX }`，即"可写则不可执行"；`map_window` 的 flags 由 ELF 段属性导出，代码段为 `P|U`（无 W），数据段为 `P|W|U|NX`。用户窗口内不存在可写可执行页。∎
- **注意**：这条只是纵深防御，因为用户本来就完全控制自己的代码；它阻断的是"把 shellcode 写进数据页再跳过去"这类利用链的一环。

### I10 设备能力封闭

**陈述**：任何 `IoPort / Mem / Irq` 能力指向的对象，都必须来自内核的**平台设备表** `Dev`（一个静态白名单），且区间/线号是白名单的子集。

- **初始**：`spawn` 时从 `Dev` 逐项构造（内核硬编码：`0x3F8..0x3FF` COM1、`0x60..0x63` PS/2、`0xB8000..0xB8FFF` VGA 文本、IRQ 1）。
- **保持**：`GRANT` 复制的是**同一个** `CapKind`（`kind: cap.kind`），不做区间改写；`PORT_*` 与 `MAP_DEVICE` 只读不写 `CS`。因此不存在"把能力扩大到别的端口/设备"的转移。∎
- **推论 I10.1**：没有端口能力的进程无法用 `PORT_IN/OUT` 访问任何端口——`cap_for` 先查能力、再查区间，两重门都必须过。

### I11 中断事件恰好一次

**陈述**：设某中断线发生 `n` 次触发（在"未屏蔽"时才会真正进入内核），则
`n = delivered + latched`，且每个锁存位至多被消费一次；不存在"投递两次"或"事件丢失"。

- **保持**：`irq::handle` 对每次触发做二择一：有等待者则**清登记 → 唤醒（delivered+1）**；无等待者则**置锁存位（latched+1）**，两种情况都立即 `pic_mask` 该线。`ALTERNATIVE` 不可能同时发生（`WAITER` 单槽）。
- **屏蔽语义**保证"未屏蔽 ⇒ 至多一个等待者或刚 ACK"：`WAIT` 是唯一放行点（除 `ACK` 重新放行），`ACK` 放行后若设备仍拉线，下一次触发只会被锁存一次。
- **消费不重复**：`WAIT` 消费锁存位用原子 `swap(false)`（实现里是 load + store 在同一原子转移内，IF=0 保证无竞争），消费后位为 0。

### I12 设备映射不重叠

**陈述**：`MAP_DEVICE` 建立的映射只落在 `[USER_DEV_BASE, USER_DEV_LIMIT)`，且不覆盖任何已有映射；映射的物理地址来自 `Dev` 白名单，**不来自帧分配器**，因此与任何进程的用户帧、内核帧都不相交。

- **证明**：`paging::map_device` 对每页先 `walk`，只要已存在就整体失败（`E_BUSY`），不做静默覆盖；区间检查在 `sys_map_device` 里完成；`Dev` 白名单里的物理区间（VGA 0xB8000 等）与 `frame::alloc` 管理的 `[1 MiB, 1 GiB)` 空闲池**重叠**——这是一个必须在初始化阶段做的裁剪：见 §7 的 R2 说明。

### I9 调度良构

**陈述**：`pick_next` 只返回 `Runnable` 进程；`Exited`/`Blocked` 永不入选；被选中者必有有效 `pml4` 与 `saved_rsp`。

- **证明**：`pick_next` 的扫描条件为 `state == Runnable`，且 `spawn` 成功后才置 Runnable（`pml4`、`saved_rsp` 均已就绪）。
- **空闲分支**：当没有 `Runnable` 但存在 `BlockedIrq` 时，调度器在当前内核栈上进入 `sti; hlt; cli` 循环（`IN_IDLE` 原子标志置位），此时 `rust_dispatch` 只处理中断源与唤醒、**不做调度决策**（避免同一内核栈递归），由外层循环在检测到 Runnable 后继续正常调度。该分支不改变 `Π`，是 stutter 转移。∎

---

## 3. 定理

### T1（内存隔离定理）

**若** A1–A6、WF(S)、I6、I7 成立，**则** `Iso(S)` 成立：用户态进程 `p` 既不能读写内核内存，也不能读写 `q ≠ p` 的用户内存。

**证明**。
(1) *内核内存*：设 `va ∈ [0, 1 GiB)`。翻译路径首级为 PML4[0] → PDPT[0]，该 PDPTE 是 1 GiB 页（PS=1）且 `U=0`。由 A1，CPL=3 访问要求路径上每级 U=1，故 #PF；IF 为 0 时 CPU 不改变内存，由 A2 该异常交付内核（DPL=0 门），内核按 `fault()` 置 `p` 为 Exited。用户无法通过"读取"获得内核内容（无旁路：无 `rdmsr` 等特权指令，A2）。
(2) *进程间*：由 I7，`Φ⁻¹(p)` 与 `Φ⁻¹(q)` 不交，且 `Σ(p)` 的 U=1 页只映射 `Φ⁻¹(p)`。故 `p` 可访问的物理帧集合恰为 `Φ⁻¹(p) ∪ (页表遍历失败的区域)`。页表帧本身属 Kernel（WF），其映射页 U=0（`new_address_space` 分配的 PML4/PD 由内核用于构造，用户不可写）。
(3) *窗口外访问*：`Σ(p)` 在 `USER_BASE..USER_END` 之外无 U=1 最终页（I7），A1 给 #PF。
(4) *跨地址空间写*：内核代写只发生在 `send` 情形①（写接收方 `blocked_buf`）与 `recv` 情形①（写自己 `buf`）。前者在 `copy_to_user_in` 中临时切到目标进程的 CR3，写的是**目标进程**的帧，符合"内核代目标写目标"；因此消息送达不会变成"写发送方自己的页"（这正是 v0.3 修掉的真实 bug，见 §6.3）。∎

**推论 T1.1**：`p` 不能通过修改自己的页表获得新映射——页表帧不在 `Φ⁻¹(p)` 内，且 `p` 无 `mov cr3` 权限（A2）。

### T2（无权限放大定理）

**若** I1、I2 成立，**则** `NoAmp(S)`：任何进程在任何时刻持有的权限，都不超过其授权链上源的权限交集。

**证明**：对 `Λ` 中能力创建事件做归纳。基：`spawn` 的能力是初始授权。步：唯一的创建转移是 `GRANT`，`rights_new = rights_req ∩ rights_src`，集合论上 `⊆ rights_src`；由归纳假设 `rights_src ⊆ 初始授权`，故 `rights_new ⊆ 初始授权`。此外 `GRANT` 自身需要 `⊇GRANT` 权限（守卫），所以没有 `GRANT` 的进程无法分发能力——**权限无法自我复制**（`rights_new` 不含 `GRANT` 时，接收方再无法转授）。∎

**推论 T2.1（最小权限）**：`probe`（pid 3）初始 CSpace 为空，由 I2 不存在任何授权链前缀，故其**永远**无法调用 SEND/RECV/GRANT 中任何一个；这一点在 §6.4 由运行时测试交叉验证。

### T3（IPC 机密性/完整性定理）

**若** I1–I5、L0 成立，**则** `Conf(S) ∧ Integ(S)`。

**证明**。
*完整性*：由 I5，每条消息至多投递一次，且由 `copy_from_user` 从**发送方自己的**窗口读出，故发送方必须持有 `⊇SEND` 的能力（`sys_send` 的首个守卫），否则 `E_INVAL` 且不产生 `Λ` 事件。
*机密性*：消息只写入 `p` 的地址空间当且仅当 `Ε(e).receiver = p`（情形①）或 `p` 正调用 RECV(情形①)。由 I4，`Ε(e).receiver = p` 只能由一次通过了 `⊇RECV` 守卫的 `recv` 设置。故无该能力者永远收不到消息。且 `blocked_buf` 由那次 `recv` 显式声明，经 I6 校验在窗口内 → 内核对目标进程的写入不越界。
*不可注入*：无 SEND 能力的进程无法写入任何端点（情形③要求经过 `cap_for` 守卫），因此不能伪造 `last_sender`。∎

### T4（无丢失唤醒定理）

**若** 在时刻 `t` 有 `Π(p)=BlockedSend(e)`，且此后某进程 `q` 以 `(e,⊇RECV)` 调用 `sys_recv`，**则** 该调用返回前 `p` 被置 Runnable，且 `p` 的 `sys_send` 返回 0。

**证明**：由 I4，`Ε(e).sender = p = BlockedSend` 一致。`q` 的 `sys_recv` 在情形①守卫 `s≠⊥` 处命中：取走 `m`、`Ε(e) := (⊥,⊥,⊥)`、`Π(p) := Runnable`、`(*fr).rax := 0`（`saved_rsp` 指向 `p` 的 `TrapFrame`，返回码写回）。整个过程在 L0 的原子区内完成，不存在"清空端点但未唤醒"的中间态；因此不存在丢失唤醒。对偶方向（`BlockedRecv` + `send`）对称。∎

**推论 T4.1（不重复唤醒）**：`Ε(e).sender` 已为 ⊥，第二次 `recv` 走情形③阻塞自己，不会重复唤醒 `p`。

### T5（内核内存安全定理）

**陈述**：在 A3、A5 与下述审计条件下，内核不存在 Rust 意义上的 UB（无悬垂引用、无数据竞争、无越界）。

**证明要素**（不是"Rust 自动保证"，而是逐项审计）：
1. **无数据竞争**：唯一的共享可变状态是 `static mut PROCS/ENDPOINTS`，所有访问点都在 `unsafe` 块中，且由 L0 保证同一时刻只有一个执行流进入内核 → 无并发访问。
2. **无悬垂**：内核不使用堆，无 `Box/Vec`；所有结构都是 `'static` 数组或 `static mut`；帧分配器的帧一旦分配永不复用（`frame.rs` 只从空闲位图取，无 `free`）。故不存在 use-after-free。
3. **越界**：数组下标均来自 `slot < SLOTS`、`pid < MAX_PROCS`、`idx < 512` 的显式检查后才使用；`Cspace::lookup` 与 `insert_at` 自带边界检查。
4. **指针**：所有裸指针来自 `frame::alloc`（页对齐、已清零）或 `saved_rsp`（栈帧，由 `isr_common` 构造且结构体布局用 `#[repr(C)]` 固定）；`TrapFrame` 的字段顺序与汇编压栈顺序在 `boot.rs` 中以注释绑定，属人工对应，列为风险点 R1。
5. **panic**：`alloc` 失败返回 `Option`，调用方一律 `shutdown_fail` 并停机，不 `unwrap`；`panic_handler` 直接停机。
∎

**风险点 R1**：`TrapFrame` 的汇编/结构体对应无编译期校验（无 `offset_of` 断言）。缓解：`scripts/run_test.sh` 覆盖了 syscall 返回值、寄存器参数传递、`iretq` 恢复等路径，任何错位都会立刻表现为测试失败。**这是本文承认的、未被形式化的对应关系之一。**

### T7（设备能力封闭定理）

**若** I10、I2 成立，**则** 进程 `p` 能触达的设备面 = 它持有能力的对象之并；无能力者无法读写任何端口、无法映射任何设备内存、无法等待任何中断线。

**证明**：三类入口（`PORT_IN/PORT_OUT/MAP_DEVICE/IRQ_WAIT/IRQ_ACK`）第一步都是 `cap_for(cur, slot, need)`：能力必须存在、类型必须匹配、权限位必须包含所需。端口还要过区间检查（`port_covers`），映射还要过窗口与重叠检查（I12），中断要过线号检查。由 I10，能力的对象来自白名单且不可被 `GRANT` 改写，故可达设备面恰为授权面。∎

**与隔离性的耦合**：`MAP_DEVICE` 建的是 `P|U|NX`（`W` 由权限决定），因此驱动程序即使被攻破，也只能读写它被授予的那几页设备内存，不能借此获得其它物理内存的映射——这正是"驱动在用户态"这一微内核前提成立的条件。

### T8（中断恰好一次定理）

**若** I11 成立，**则** 每条中断线的每次触发恰好导致一次事件（投递或锁存），且锁存事件最终被唯一一次 `WAIT` 取走。

**证明**：见 I11 的保持论证：处理器在 `handle` 中对单槽 `WAITER` 做互斥判定，并立即屏蔽该线；事件计数满足 `n = delivered + latched`；锁存位是布尔且消费即清零。∎
**边界**：此定理只覆盖"内核这一侧"的语义；若设备在屏蔽期间丢了自己的状态（例如 UART FIFO 溢出），内核无从得知——这是 §7 的未证明项。

### T6（不成立的性质：无死锁）

**命题 `DeadlockFree` 为假。** 反例：进程 A 在端点 `e₀` 上 `BlockedSend`（无接收者），进程 B 在端点 `e₁` 上 `BlockedSend`（无接收者）。两者都等待对方，`pick_next` 无 Runnable 可选，系统停滞（定时器仍在跑，但无进展）。

**说明**：这是**同步会合（rendezvous）IPC 的固有性质**，而非缺陷：内核不提供缓冲队列（单槽），因此"无人接收则发送方阻塞"必然可导致相互等待。我们**只证明无丢失唤醒（T4），不证明无饥饿**。若需要死锁自由，需要（a）引入有界缓冲队列 +（b）超时机制，并把活性命题改写为"在公平调度与超时假设下"的有界活性——这超出当前实现，明确列为未完成工作。

---

## 4. 不变量 ↔ 代码对应表

| 不变量 / 定理 | 关键代码 | 位置 |
|---|---|---|
| L0 原子性 | 中断门标志 `0x8E`（bit8=0 清 IF）；`int 0x80` DPL=3；`sti` 仅在 `iretq` 前 | `arch.rs:127-131,225`；`proc.rs:315` |
| I1/I2 能力 | `Cap`/`Cspace::lookup`（`need` 位与）；`sys_grant` 掩码 | `cap.rs:52-70`；`syscall.rs:170-186` |
| I3 互斥 | `sys_send`/`sys_recv` 三情形守卫与"先清零再投递" | `syscall.rs:60-135` |
| I4 一致 | 同一原子转移内同时改 `Ε` 与 `Π` | 同上 |
| I5 至多一次 | 投递前 `ep.sender_pid = 0` / `ep.receiver_pid = 0` | `syscall.rs:66,113` |
| I6 指针窗口 | `user_ptr_ok`（下界 + checked_add） | `proc.rs:170-178` |
| I7 分离 | `new_address_space`（私有 PDPT + 整表拷贝 + U 语义）；`elf::load` 只写本进程 | `paging.rs:45-67`；`elf.rs` |
| I8 W^X | `merge_flags` 的 `writable && !exec` 规则 | `paging.rs:142-165` |
| I9 调度 | `pick_next` 只选 `Runnable` | `proc.rs:389+` |
| T1 隔离 | 上述 I6+I7 + `copy_to_user_in` 切 CR3 | `proc.rs`（`copy_to_user_in`） |
| T2 无放大 | `sys_grant` 的 `& cap.rights` | `syscall.rs:170` |
| T3/T4 IPC | 三情形转移 + L0 | `syscall.rs:60-135` |
| T5 内存安全 | 无堆、帧不复用、边界检查、`shutdown_fail` | `frame.rs`、`proc.rs` |
| I10/T7 设备封闭 | `CapKind::{IoPort,Mem,Irq}` + `cap_for` 双重门 + `grant` 复制同一对象 | `cap.rs`、`syscall.rs:port_in/out,map_device,irq_*` |
| I11/T8 中断语义 | 单槽 `WAITER` + 锁存位 + 触发即屏蔽 + ACK 重放行 | `irq.rs`、`arch.rs:pic_mask/unmask/irq_eoi` |
| I12 映射不重叠 | `map_device` 先 `walk` 判重、`USER_DEV_*` 窗口检查 | `paging.rs:map_device`、`syscall.rs:sys_map_device` |
| L1 中断可见性 | 调度/中断共享状态一律用 `AtomicU8/AtomicBool/AtomicU64` | `proc.rs:STATES/IN_IDLE`、`irq.rs:WAITER/PENDING` |

---

## 5. 机械化验证：有界模型检验

`proof/model_check.py` 把 §1.2 的状态机的**有限抽象**（3 进程 / 2 端点 / 2 槽 / 每进程至多 2 条消息 / 载荷抽象为 token）编码为 Python，用 BFS 穷举所有可达状态，在每个状态上检查 I1–I5 的对应性质（能力合法性、端点互斥、阻塞一致、消息单次投递、消息来源自洽）。

**结果（实测）**

| 深度 | 可达状态 | 检查转移 | 结果 |
|---|---|---|---|
| 4 | 992 | 2 569 | PASS |
| 6 | 4 621 | 14 415 | PASS |
| 8 | 14 552 | 48 796 | PASS |
| 10 | 36 812 | 126 880 | PASS |
| 12 | 76 648 | 269 888 | PASS |

**为什么这个 PASS 不是空转**：检验器内置三个"变异内核"，把实现中真正起作用的检查逐条去掉，检验器必须报 FAIL：

```
[amplify]      grant 不做权限交集        → 检出 I1 违反   OK
[no_exclusive] 忘记先清 sender 就登记 receiver → 检出 I2 违反   OK
[no_clear]     取走消息后不清空端点      → 检出 I4 重复投递   OK
```

三个变异全部被检出，说明上述 PASS 确实由这些检查带来，而不是模型太弱。

**中断语义模型（模型 B）**：独立穷举 `(waiter, pending, masked)` 三轴状态，检查"每次触发恰好投递或锁存一次""锁存不被覆盖""触发后立即屏蔽"。363 个可达状态 / 685 条转移全部满足；变异 `no_remask`（触发后不重新屏蔽）被检出为"中断风暴"。

**局限**：有界（深度 12、载荷抽象）→ 只覆盖短执行序列；抽象掉了页表/权限位/地址，故 I6–I8 **不在**模型检验范围内（它们依赖 §3 的人工证明与 §6 的运行测试）。这是一种"分工"：能用小状态空间机检的（协议层）机检，依赖硬件语义的（内存层）人工证 + 实测。

---

## 6. 运行时验证（QEMU，GRUB 引导真实 ISO）

### 6.1 测试装置
`make test` → 生成 ISO → `qemu-system-x86_64 -cdrom ... -serial file:... -device isa-debug-exit`，断言串口输出 13 项 + QEMU 退出码 33。

### 6.2 通过结果（摘要）

```
[kernel] spawn "root    " pid=1 ... caps=2
[kernel] spawn "server  " pid=2 ... caps=2
[kernel] spawn "probe   " pid=3 ... caps=0
probe: about to write kernel address 0x100000
[kernel] exception vec=14 err=0x7 rip=0x40000506 cr2=0x100000 from_user=true
server: served ping 0
root: ping 0 -> 0 (from pid 2)
...
root: ping 4 -> 4 (from pid 2)
server: served 5 requests
root: all 5 round-trips ok
[kernel] ipc messages delivered: 10
[kernel] pid 3 ... exit=-1
MICROKERNEL: SELF-TEST OK
```

### 6.3 这些日志分别验证了什么

- `vec=14 err=0x7 cr2=0x100000`：T1 的直接见证。`err=0x7` = P(1)+W(1)+U(1)，即"用户态写一个有页表项的页"，被 U=0 拦下；`cr2` 正是探针写的目标。探针未走到"ISOLATION BROKEN"分支（断言 `checknot`）。
- `exit=-1` + 后续进程正常运行：证明内核捕获越权异常并**只杀死违规进程**，未恐慌、未停机（T1 的"故障局部化"）。
- `ping N -> N (from pid 2)`：T3/T4 的端到端见证——消息内容、来源 pid、投递次数都正确。
- `ipc messages delivered: 10`：I5 的计数见证（5 次请求 + 5 次应答，无重复、无丢失）。

### 6.4 用户态驱动实测（设备抽象三件套）

pid 4 的 `driver` 不经过任何内核打印通道，直接操作硬件：

```
driver: port out ok
driver: mmio map at va=0x40200000 write+readback ok
driver: waiting for keyboard irq
driver: irq=1 scancode=0x1e
driver: com1 line sent
driver: done
[kernel] irq: delivered=1 latched=0 acked=1
```

- `port out` / `COM1 via port OUT OK`：驱动用 `PORT_OUT` 写 `0x3F8`、用 `PORT_IN` 轮询 `0x3FD` 的 THRE 位，**整行文本由用户态直接驱动 UART 发出**，出现在宿主串口日志里。
- `mmio map ... write+readback ok`：`MAP_DEVICE` 把 VGA 文本缓冲（`0xB8000`）映射到 `0x4020_0000`，写入 `VGA-MMIO-OK` 后**读回校验**（证明 MMIO 读写都通，不是只写）。
- `irq=1 scancode=0x1e`：驱动 `IRQ_WAIT(1)` 挂起 → 测试脚本通过 QEMU monitor `sendkey a` 注入真实按键 → 内核把 IRQ1 投递给用户态 → 驱动读 PS/2 数据口 `0x60` 拿到 `0x1e`（'a' 的扫描码）→ `IRQ_ACK`。这一条链路同时验证了 T7 与 T8。

### 6.5 一个真实反例（说明这些证明不是装饰）

开发过程中出现过两次**违反不变量的真实 bug**，都由上述模型/测试暴露：
1. **跨地址空间投递错位**：内核在发送方 CR3 下写"接收方缓冲区"，两个进程虚拟地址相同但物理页不同 → 消息写进了发送方自己的页，root 收到全 NUL。这正是 T1 证明里 (4) 那一句所依赖的 `copy_to_user_in` 切 CR3 的作用；修复后日志才出现 `pong N`。
2. **两进程共享 boot PDPT**：早期 `new_address_space` 复用引导期 PDPT，各进程页表互相串改，直接破坏 I7。改成私有 PDPT + 整表拷贝后解决。
3. **编译器缓存了中断侧的写（最隐蔽的一个）**：进程状态最初放在 `static mut PROCS[i].state` 里，中断处理程序会改它。加打印时系统正常，去掉打印就永远看不到唤醒——原因是优化器不认为"另一个执行流"会写这块内存，把空闲循环里的读取折叠成了常量。**这是 I11/T4 在真实机器上的反例**：形式化语义没错，代码生成违背了语义。修法是把调度/中断共享的状态全部改成原子类型（`AtomicU8` 状态数组、`AtomicBool IN_IDLE`、`AtomicU64 WAITER`），用 `SeqCst` 保证可见性。这条经验已经写成引理 L1 并进入 §4 的代码映射表。

---

## 7. 明确**未**证明的内容

1. **功能正确性**：不证明 IPC "语义正确"（例如消息顺序、恰好 5 轮），只证明"至多一次、来源可验"。功能由 §6 的具体用例覆盖。
2. **侧信道**：无恒定时间保证；计时/缓存/分支预测侧信道不在模型内。
3. **ROP/JOP 与用户态自身漏洞**：用户进程被攻破不在威胁模型内（微内核的假设是"用户态组件可以不可信"，因此隔离比"用户态不可攻破"更重要）。
4. **SMP**：A3 是硬前提；若开多核，需引入每 CPU 的锁与 `PROCS` 的并发协议，现有 I3/I4 的证明不成立。
5. **硬件/固件**：A1/A2 是公理；SMM、微码、恶意 GRUB、DMA 均不在内。
6. **编译器与工具链**：A5 是公理级假设，未做 CompCert 式验证。
7. **中断风暴 / 资源耗尽**：帧分配器耗尽、端点耗尽时的行为只保证 `shutdown_fail` 停机（fail-stop），不保证可用性。
8. **活性/公平性**：T6 明确给出反例，`DeadlockFree` 为假。
9. **`TrapFrame` 汇编对应（R1）**：人工对应，无编译期断言，仅靠测试覆盖。
10. **设备白名单与帧池的重叠（R2）**：`Dev` 白名单里的 VGA（`0xB8000`）落在帧分配器管理区间内；当前实现依赖"该帧从未被 `alloc` 分出去"这一事实（引导期只映射了用户窗口与内核页），属于**运行期巧合**而非结构性保证。正确做法是把设备区间从帧池中显式切除（hole punching），并在 `spawn` 时校验；这是已知的设计债。
11. **设备的内部状态**：内核只保证"中断事件不丢不重"，不保证设备 FIFO/寄存器语义（例如 UART 溢出、PS/2 控制器丢弃字节）。
12. **驱动自身的正确性**：驱动在用户态，可能被攻破（ROP 等）；证明只覆盖"被攻破的驱动仍只能触达其能力面"（T7）。

---

## 8. 复现

```bash
cd /home/user/Doubao/chats/38455541895714306
export PATH="$HOME/.cargo/bin:$PATH"

make iso        # 构建 kernel.elf + init.elf + GRUB ISO
make test       # QEMU 跑自测，13 项断言 + 退出码 33
python3 proof/model_check.py --depth 12   # 有界模型检验 + 3 个变异测试
```

产物：`build/microkernel.iso`（可直接 `qemu-system-x86_64 -cdrom` 或刻盘，GRUB 引导，加载 `/boot/init.elf`）。

---

## 附录 A：证明结构一览

```
A1–A6 (硬件/环境公理)
   │
   ├─ L0 内核原子性（A3 + 中断门）
   │     │
   ├─ I1..I9（归纳：初始成立 + 每个转移保持）
   │     │
   ├─ T1 内存隔离 ── 需 I6,I7 + A1
   ├─ T2 无权限放大 ── 需 I1,I2
   ├─ T3 IPC 机/完整性 ── 需 I1..I5 + L0
   ├─ T4 无丢失唤醒 ── 需 I3,I4 + L0
   ├─ T5 内核内存安全 ── 需审计 + A3,A5
   └─ T6 死锁自由 = 假（反例）
```

## 附录 B：术语

- **能力（capability）**：`(endpoint_id, rights)` 二元组，只能由内核在 `spawn`/`grant` 时写入 CSpace。
- **会合（rendezvous）IPC**：发送与接收必须在时间上重叠，内核不缓冲，单槽。
- **U 位**：页表项的用户/超级用户位；CPL=3 访问要求整条路径 U=1。
- **W^X**：同一页不可同时可写与可执行。
