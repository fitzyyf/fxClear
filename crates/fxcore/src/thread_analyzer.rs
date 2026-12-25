//! 进程线程分析与死锁侦探：
//! - 实时线程采集：基于内核 `proc_pidinfo`（flavor 28 枚举 thread_id + flavor 15 查询详情），
//!   无需 root、无需开发者模式、不暂停目标进程，微秒级返回全部线程的 TID、名称、状态、CPU 时间、休眠秒数。
//! - 调用栈抓取：使用苹果自带签名工具 `/usr/bin/sample <pid> 0 -mayDie -stdoutOnly -noSwiftAsync`（单次快照 ~150ms，不写临时文件）。
//! - 死锁识别：双采样（推荐 ≥1.5 秒窗口）比对——只把「锁争用阻塞 + 两次栈签名完全一致 + 窗口内 CPU 时间零增长」的线程标为死锁嫌疑/确认；
//!   严格区分条件变量等待（`pthread_cond_wait` / `__psynch_cvwait`）、IO 多路复用、Mach 消息循环等正常睡眠，绝不误报正常空闲线程！
//! - Java 专项：对 Java 进程优先调用官方 `jstack -l`（或进程同级 JDK 的 `jstack`）提取精确锁地址与死锁环。

use std::collections::{HashMap, HashSet};

use crate::fsutil;

const PROC_PIDLISTTHREADIDS64: libc::c_int = 28; // 返回进程全部线程的内核 64 位 thread_id 数组
const PROC_PIDTHREADID64INFO: libc::c_int = 15;  // arg 传 64 位 thread_id，返回 proc_threadinfo

/// 与 XNU `struct proc_threadinfo` 严格 1:1 对齐（实测 `proc_pidinfo` 返回字节数 = 112）
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcThreadInfoRaw {
    pub pth_user_time: u64,      // ns（纳秒）
    pub pth_system_time: u64,    // ns
    pub pth_cpu_usage: i32,      // 内核平滑 cpu usage（千分比基准 1000）
    pub pth_policy: i32,
    pub pth_run_state: i32,
    pub pth_flags: i32,
    pub pth_sleep_time: i32,     // 连续睡眠秒数
    pub pth_curpri: i32,
    pub pth_priority: i32,
    pub pth_maxpriority: i32,
    pub pth_name: [i8; 64],      // offset 48，长度 64
}

#[derive(Debug, Clone)]
pub struct ThreadInfo {
    pub tid: u64,
    pub name: String,
    pub run_state: i32,
    pub state_label: String,
    pub cpu_percent: f64,     // 差分实时单核占用百分比（100% = 吃满 1 核）
    pub cpu_time_ms: f64,
    pub user_time_ns: u64,
    pub system_time_ns: u64,
    pub sleep_secs: i32,
    pub priority: i32,
}

fn run_state_label(s: i32) -> String {
    match s {
        1 => "运行中".to_string(),
        2 => "已停止".to_string(),
        3 => "睡眠等待".to_string(),
        4 => "不可中断等待".to_string(),
        5 => "已挂起".to_string(),
        _ => format!("未知({})", s),
    }
}

/// 通过 proc_pidinfo 微秒级采集目标进程全部线程（不传 prev 时 cpu_percent 回退用内核 pth_cpu_usage/10）
pub fn fetch_threads_proc_info(pid: i32, prev: Option<(&HashMap<u64, (u64, u64)>, f64)>) -> Vec<ThreadInfo> {
    if pid <= 0 { return Vec::new(); }
    // 1. flavor 28 枚举全部 thread_id（uint64_t 数组）
    let mut buf_tids = vec![0u64; 16384]; // 最多预分配 16384 线程（足够覆盖任何用户进程）
    let n_bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDLISTTHREADIDS64,
            0,
            buf_tids.as_mut_ptr() as *mut libc::c_void,
            (buf_tids.len() * std::mem::size_of::<u64>()) as libc::c_int,
        )
    };
    if n_bytes <= 0 { return Vec::new(); }
    let count = (n_bytes as usize) / std::mem::size_of::<u64>();
    buf_tids.truncate(count.min(buf_tids.len()));

    let now_ts = std::time::Instant::now();
    let _ = now_ts;
    let mut out = Vec::with_capacity(buf_tids.len());
    for &tid in &buf_tids {
        let mut raw = ProcThreadInfoRaw {
            pth_user_time: 0, pth_system_time: 0, pth_cpu_usage: 0, pth_policy: 0,
            pth_run_state: 0, pth_flags: 0, pth_sleep_time: 0, pth_curpri: 0,
            pth_priority: 0, pth_maxpriority: 0, pth_name: [0; 64],
        };
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                PROC_PIDTHREADID64INFO,
                tid,
                &mut raw as *mut ProcThreadInfoRaw as *mut libc::c_void,
                std::mem::size_of::<ProcThreadInfoRaw>() as libc::c_int,
            )
        };
        if n < (std::mem::size_of::<ProcThreadInfoRaw>() as libc::c_int) { continue; }

        let name = raw.pth_name.iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8 as char)
            .collect::<String>();
        let name = if name.trim().is_empty() { String::new() } else { name };

        let total_ns = raw.pth_user_time.saturating_add(raw.pth_system_time);
        let cpu_percent = if let Some((prev_map, prev_dt_secs)) = prev {
            if let Some((prev_ns, _)) = prev_map.get(&tid) {
                let d_ns = total_ns.saturating_sub(*prev_ns) as f64;
                ((d_ns / (prev_dt_secs.max(0.05) * 1_000_000_000.0)) * 100.0).min(100.0)
            } else { (raw.pth_cpu_usage as f64 / 10.0).min(100.0) }
        } else {
            (raw.pth_cpu_usage as f64 / 10.0).min(100.0)
        };

        out.push(ThreadInfo {
            tid,
            name,
            run_state: raw.pth_run_state,
            state_label: run_state_label(raw.pth_run_state),
            cpu_percent,
            cpu_time_ms: total_ns as f64 / 1_000_000.0,
            user_time_ns: raw.pth_user_time,
            system_time_ns: raw.pth_system_time,
            sleep_secs: raw.pth_sleep_time,
            priority: raw.pth_curpri,
        });
    }
    out
}

/// 快速线程缓存采样辅助：两次调用之间算出精确的实时 CPU%（线程循环采集器持有）
#[derive(Default)]
pub struct ThreadCpuSampler {
    pub prev_map: HashMap<u64, (u64, u64)>,
    pub prev_time: Option<std::time::Instant>,
}

impl ThreadCpuSampler {
    pub fn sample(&mut self, pid: i32) -> Vec<ThreadInfo> {
        let prev_pair = self.prev_time.map(|t| (t.elapsed().as_secs_f64(), std::time::Instant::now()));
        let dt = prev_pair.map(|(d, _)| d);
        let list = fetch_threads_proc_info(pid, dt.map(|d| (&self.prev_map, d)));
        self.prev_map = list.iter().map(|t| (t.tid, (t.user_time_ns.saturating_add(t.system_time_ns), t.priority as u64))).collect();
        self.prev_time = Some(std::time::Instant::now());
        list
    }
}

// ===================== sample 调用栈抓取与解析 =====================

#[derive(Debug, Clone)]
pub struct StackFrame {
    pub symbol: String,
    pub binary: String,
    pub addr: String,      // 如 "0x10442c56c"
    pub source_loc: String, // 如 "dk_demo.c:13"（无符号行号则为空）
}

#[derive(Debug, Clone)]
pub struct SampledThread {
    pub tid: u64,
    pub label: String,          // 行内原始标签（如 "DispatchQueue_1: com.apple.main-thread (serial)" 或 "deadlock-worker-1"）
    pub queue_label: String,    // GCD 队列名（若有）
    pub frames: Vec<StackFrame>, // 从调用者（根 start/thread_start）到叶子（栈顶）顺序排列
}

impl SampledThread {
    pub fn is_main_thread(&self) -> bool {
        self.queue_label.contains("com.apple.main-thread")
            || (!self.frames.iter().any(|f| f.symbol.contains("thread_start")) && self.frames.iter().any(|f| f.symbol == "main" || f.symbol == "start"))
    }

    pub fn display_name(&self) -> String {
        if !self.queue_label.is_empty() { return self.queue_label.clone(); }
        if !self.label.is_empty() { return self.label.clone(); }
        format!("Thread-{}", self.tid)
    }

    pub fn leaf_frame(&self) -> Option<&StackFrame> {
        self.frames.last()
    }

    /// 用于跨采样比对的栈指纹：取业务与系统关键帧（过滤纯地址偏移无关的样本计数，按 symbol+binary+addr 拼接）
    pub fn stack_fingerprint(&self) -> String {
        // 单次采样同一线程只有一条线性栈，帧地址序列已唯一精确（ASLR 基址不变下两次采样地址完全相同）
        self.frames.iter().map(|f| format!("{}@{}|", f.symbol, f.addr)).collect::<Vec<_>>().join("->")
    }

    /// 提取业务代码位置（排除系统框架、libpthread、libdispatch 等底层库帧）：
    /// 返回形如 "t1 · dk_demo.c:13" 或 "main · main.c:40" 的人类可读位置
    pub fn business_location(&self) -> String {
        const SYS_BINS: &[&str] = &[
            "dyld", "libsystem_kernel.dylib", "libsystem_pthread.dylib", "libsystem_c.dylib",
            "libdispatch.dylib", "libsystem_blocks.dylib", "libxpc.dylib", "libobjc.A.dylib",
            "CoreFoundation", "Foundation", "libsystem_malloc.dylib", "libsystem_platform.dylib",
        ];
        // 从叶子向根部找第一个非系统库的帧
        for f in self.frames.iter().rev() {
            let is_sys = SYS_BINS.iter().any(|b| f.binary == *b || f.binary.starts_with(b))
                || f.binary.contains("libsystem_")
                || f.symbol == "start"
                || f.symbol == "thread_start"
                || f.symbol.starts_with("_pthread_");
            if !is_sys {
                if !f.source_loc.is_empty() {
                    return format!("{} · {}", f.symbol, f.source_loc);
                }
                return format!("{} (in {})", f.symbol, f.binary);
            }
        }
        // 如果全是系统帧，给最外层有意义的业务符号兜底
        if let Some(f) = self.frames.iter().find(|f| !f.symbol.contains("thread_start") && f.symbol != "start") {
            return format!("{} ({})", f.symbol, f.binary);
        }
        "（栈信息未提供业务符号）".to_string()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SampleCapture {
    pub threads: Vec<SampledThread>,
    pub raw_summary: String,
}

/// 通过 `proc_pidinfo` 获取目标进程当前真实线程总数（用于校验抓栈是否完整）
pub fn proc_thread_count(pid: i32) -> usize {
    if pid <= 0 { return 0; }
    // 直接用 flavor 28 枚举 thread_id 个数，零结构体偏移依赖、100% 准确
    let mut tids = [0u64; 8192];
    let nb = unsafe {
        libc::proc_pidinfo(pid, PROC_PIDLISTTHREADIDS64, 0, tids.as_mut_ptr() as *mut libc::c_void, (tids.len() * 8) as libc::c_int)
    };
    if nb > 0 { (nb as usize) / 8 } else { 0 }
}

/// 执行一次全量线程快照（不写 /tmp 临时文件，仅输出 stdout）：
/// 使用标准采样窗口 `0.2s` 间隔 `100ms`（实测耗时 ~190ms，走完整 stackshot 遍历），并做抓栈线程数完整度自检与自动重试。
pub fn capture_sample(pid: i32, timeout_secs: u64) -> Result<SampleCapture, String> {
    let pid_str = pid.to_string();
    let expected_t = proc_thread_count(pid);
    let mut last_err = String::new();

    for attempt in 0..3 {
        let res = fsutil::run_process(
            "/usr/bin/sample",
            &[pid_str.as_str(), "0.2", "100", "-mayDie", "-stdoutOnly", "-noSwiftAsync"],
            timeout_secs.max(8),
        );
        if res.stdout.trim().is_empty() || !res.stdout.contains("Call graph:") {
            let err = res.stderr.trim();
            last_err = if err.contains("do not have appropriate privileges") {
                "该进程属于其他用户（如 root）或受 macOS 系统保护，当前权限无法读取其线程栈。只有你自己的普通用户进程可以直接抓栈。".to_string()
            } else if err.contains("No such process") || err.contains("terminated") || err.contains("can't be sampled") {
                "目标进程已经退出（或正在退出），无法抓取线程信息。".to_string()
            } else if res.timed_out {
                "抓取线程栈超时（目标进程过大或系统正忙），请稍后重试。".to_string()
            } else {
                format!("抓取失败：{}", if err.is_empty() { "sample 未返回完整快照".into() } else { err.chars().take(200).collect::<String>() })
            };
            // 权限/进程退出类错误重试无意义，直接返回
            if last_err.contains("权限") || last_err.contains("退出") || last_err.contains("保护") {
                return Err(last_err);
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            continue;
        }

        let mut cap = parse_sample_output(&res.stdout);
        let got = cap.threads.len();
        // 若栈线程数明显少于真实线程数（例如只抓到 1 个而其他线程都丢了），判为不完整样本并自动重试
        let incomplete = expected_t >= 3 && got < expected_t.saturating_sub(1).min(2).max(expected_t / 2) && got * 2 < expected_t;
        if incomplete && attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(180));
            continue;
        }
        cap.raw_summary = format!("共解析出 {} 个线程调用栈（进程当前 {} 线程）", got, expected_t.max(got));
        return Ok(cap);
    }
    Err(if last_err.is_empty() { "未能获取完整的线程调用栈快照，请重试".into() } else { last_err })
}

pub fn parse_sample_output(text: &str) -> SampleCapture {
    let mut threads: Vec<SampledThread> = Vec::new();
    let mut cur: Option<SampledThread> = None;
    let mut in_call_graph = false;

    for raw_line in text.lines() {
        if raw_line.trim_start().starts_with("Call graph:") {
            in_call_graph = true;
            continue;
        }
        if !in_call_graph { continue; }
        let t = raw_line.trim();
        if t.is_empty() { continue; }
        // Call graph 结束标志段（Binary Images / Total number in stack）
        if t.starts_with("Total number in stack") || t.starts_with("Binary Images:") || t.starts_with("Sort by top of stack") || t.starts_with("Legend:") {
            break;
        }

        // 判断是不是顶层线程头（含 "Thread_" 且当前行不以 "+ " 等树形缩进帧形式出现：直接匹配正则 ^\s*\d+\s+Thread_\d+）
        if let Some(tid) = parse_thread_header_tid(raw_line) {
            if let Some(done) = cur.take() {
                threads.push(done);
            }
            let after = raw_line.trim_start();
            let after_tid = after.split_once(&format!("Thread_{}", tid)).map(|x| x.1).unwrap_or("");
            let mut label = after_tid.trim().to_string();
            // 去掉 GCD 后缀修饰 (serial) / (concurrent)
            let mut queue_label = String::new();
            if label.starts_with(':') {
                label = label.trim_start_matches(':').trim().to_string();
            }
            if let Some(dq_pos) = label.find("DispatchQueue_") {
                // 形如 "DispatchQueue_1: com.apple.main-thread  (serial)"
                let rest = &label[dq_pos..];
                if let Some(colon) = rest.find(':') {
                    let qname = rest[colon + 1..].trim();
                    let qclean = qname.split("  (").next().unwrap_or(qname).trim().to_string();
                    queue_label = qclean.clone();
                    label = qclean;
                }
            }
            cur = Some(SampledThread { tid, label, queue_label, frames: Vec::new() });
            continue;
        }

        // 解析栈帧行：必须包含 [0x...] 或 (in ...)，排除非栈内容
        if let Some(frame) = parse_stack_frame_line(raw_line) {
            if let Some(th) = &mut cur {
                th.frames.push(frame);
            }
        }
    }
    if let Some(done) = cur.take() {
        threads.push(done);
    }

    // 如果某线程名字是空且 label 像数字后缀就保持展示可读；主线程补名称
    for th in &mut threads {
        if th.is_main_thread() && th.label.is_empty() {
            th.label = "主线程 (main-thread)".to_string();
        }
    }

    SampleCapture {
        threads,
        raw_summary: format!("解析出 {} 个线程调用栈", text.lines().filter(|l| l.contains("Thread_")).count()),
    }
}

fn parse_thread_header_tid(line: &str) -> Option<u64> {
    let s = line.trim_start();
    // 开头应为 "数字 Thread_"（样本计数 + Thread_<id>），排除子栈里恰好以 Thread_ 命名的符号（子栈缩进含 + ）
    let first_sp = s.find(char::is_whitespace)?;
    let head_num = &s[..first_sp];
    if !head_num.chars().all(|c| c.is_ascii_digit()) || head_num.is_empty() { return None; }
    // 若前 4 个非空白字符含 '+' / '|' / ':'，说明是子帧而非顶层线程头
    let first_char = s.chars().next()?;
    if !first_char.is_ascii_digit() { return None; }
    let rest = s[first_sp..].trim_start();
    let rest_tid = rest.strip_prefix("Thread_")?;
    let digits: String = rest_tid.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() { return None; }
    digits.parse::<u64>().ok()
}

fn parse_stack_frame_line(line: &str) -> Option<StackFrame> {
    let t = line.trim();
    if t.contains("Thread_") && t.chars().take(20).any(|c| c == '+' || c == '|') {
        // 若是子调用里真的叫 Thread_... 不强行排除，继续靠 [0x 判定
    }
    // 找 [0x...] 帧地址段
    let bracket_pos = t.rfind('[')?;
    let close_pos = t[bracket_pos..].find(']')? + bracket_pos;
    let addr_str = &t[bracket_pos + 1..close_pos];
    if !addr_str.starts_with("0x") { return None; }

    // binary: (in xxx) 或 load address 0x... 前的 (in yyy)
    let binary = if let Some(in_pos) = t[..bracket_pos].rfind("(in ") {
        let tail = &t[in_pos + 4..bracket_pos];
        let end = tail.find(')').unwrap_or(tail.len());
        tail[..end].trim().to_string()
    } else {
        String::new()
    };

    // symbol: 剥掉行首的样本计数、树绘制符号（+ | : ! - 空格），截到 "(in " 或 "load address" 前
    let before_in = if let Some(in_pos) = t[..bracket_pos].rfind("(in ") {
        &t[..in_pos]
    } else if let Some(ld_pos) = t[..bracket_pos].find("load address") {
        &t[..ld_pos]
    } else {
        &t[..bracket_pos]
    };
    // 去掉开头的样本数（如 "1 "）和树线符
    // 先剥离开头的样本数与树线绘制符号（保留 ObjC "+[NS...]" 等真实符号前缀）
    let raw_tokens: Vec<&str> = before_in.split_whitespace().collect();
    // 样本数一般是最前面纯数字的 token，其后带 + / | / 单个标点 token 去掉
    let mut idx = 0;
    while idx < raw_tokens.len() {
        let tok = raw_tokens[idx];
        let is_num = !tok.is_empty() && tok.chars().all(|c| c.is_ascii_digit());
        // 纯树形绘制 token（仅由 + | : ! - 组成），跳过；ObjC "+[Class..." 含 '[' 则保留
        let is_tree = tok.chars().all(|c| matches!(c, '+' | '|' | ':' | '!' | '-')) && !tok.contains('[');
        if is_num || is_tree {
            idx += 1;
        } else {
            break;
        }
    }
    let symbol = raw_tokens[idx..].join(" ").trim().to_string();
    if symbol.is_empty() { return None; }

    // 源码位置：'[0x...]' 之后的内容，例如 "  dk_demo.c:13"
    let after_bracket = t[close_pos + 1..].trim();
    let source_loc = if after_bracket.contains(':') && !after_bracket.contains(' ') {
        after_bracket.to_string()
    } else {
        String::new()
    };

    Some(StackFrame { symbol, binary, addr: addr_str.to_string(), source_loc })
}

// ===================== 阻塞/死锁分类与诊断 =====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadWaitClass {
    MutexLock,     // pthread_mutex_lock 锁争用
    RwLock,        // 读写锁争用
    FairLock,      // os_unfair_lock / ulock 公平锁争用（Rust/Swift/C++ 常见锁）
    CondVar,       // pthread_cond_wait 条件变量（正常，非死锁）
    ThreadJoin,    // pthread_join 等待子线程结束（若子线程死锁则连带卡住）
    MachIpc,       // mach_msg 消息循环（正常）
    TimedSleep,    // sleep/usleep/nanosleep 定时休眠（正常）
    IoWait,        // select/poll/kevent/read/write 等 IO 等待（正常）
    Running,       // 正在执行 CPU
    Stopped,       // 已停止/挂起
    OtherWait,     // 其他睡眠
}

impl ThreadWaitClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::MutexLock => "等互斥锁",
            Self::RwLock => "等读写锁",
            Self::FairLock => "等公平锁",
            Self::CondVar => "睡眠等待",
            Self::ThreadJoin => "等子线程",
            Self::MachIpc => "消息等待",
            Self::TimedSleep => "定时休眠",
            Self::IoWait => "IO等待",
            Self::Running => "运行中",
            Self::Stopped => "已停止",
            Self::OtherWait => "其他等待",
        }
    }

    /// 鼠标悬停时展示的详细通俗解释（不占列表宽度）
    pub fn tip(self) -> &'static str {
        match self {
            Self::MutexLock => "正在排队等一把互斥锁被释放（pthread_mutex_lock）",
            Self::RwLock => "正在排队等读写锁（pthread_rwlock）",
            Self::FairLock => "正在等待公平锁 / 自旋锁释放（常见于 Rust / Swift 锁）",
            Self::CondVar => "条件变量等待（pthread_cond_wait）：正常睡眠等通知，不是死锁",
            Self::ThreadJoin => "正在调用 pthread_join 等子线程跑完：如果子线程死锁，它也会被一起拖住",
            Self::MachIpc => "Mach 消息循环等待：正常空闲事件循环，不是死锁",
            Self::TimedSleep => "sleep / usleep 定时休眠中：正常行为",
            Self::IoWait => "正在等磁盘读写或网络 IO 返回：正常等待",
            Self::Running => "正在 CPU 上执行计算",
            Self::Stopped => "线程被暂停或挂起",
            Self::OtherWait => "其他内核睡眠原因",
        }
    }

    pub fn is_lock_contention(self) -> bool {
        matches!(self, Self::MutexLock | Self::RwLock | Self::FairLock)
    }
}

/// 分类一个采样线程的等待类型（按栈顶叶子附近的原语精确判断，排除正常睡眠误报）
pub fn classify_wait(th: &SampledThread, run_state: Option<i32>) -> ThreadWaitClass {
    let n = th.frames.len();
    let has_sym = |keys: &[&str]| -> bool {
        th.frames.iter().any(|f| {
            let s = f.symbol.as_str();
            keys.iter().any(|k| s.contains(k))
        })
    };
    // 叶端（最后 8 帧）辅助判断，防止深层栈底不相干的符号干扰
    let start_idx = n.saturating_sub(8);
    let leaf_has = |keys: &[&str]| -> bool {
        th.frames[start_idx..].iter().any(|f| keys.iter().any(|k| f.symbol.contains(k)))
    };

    // 1. 最靠近叶子的系统原语优先判定（顺序不能颠倒：cvwait 顶端的 mutex relock 不应误判，但 cvwait 本身不含 __psynch_mutexwait）
    // 从叶向根找到第一个“阻塞原语锚点”
    for f in th.frames.iter().rev().take(8) {
        let s = f.symbol.as_str();
        if s.contains("__psynch_cvwait") || s.contains("_pthread_cond_wait") || s.contains("pthread_cond_timedwait") {
            return ThreadWaitClass::CondVar;
        }
        if s.contains("__psynch_mutexwait") || s.contains("_pthread_mutex") || s.contains("pthread_mutex_lock") {
            return ThreadWaitClass::MutexLock;
        }
        if s.contains("__psynch_rw_") || s.contains("pthread_rwlock") {
            return ThreadWaitClass::RwLock;
        }
        if s.contains("__ulock_wait") || s.contains("ulock_wait") || s.contains("os_unfair_lock") {
            // 检查外层调用是不是 pthread_join（join 底层也走 __ulock_wait）
            if has_sym(&["pthread_join", "_pthread_join"]) {
                return ThreadWaitClass::ThreadJoin;
            }
            return ThreadWaitClass::FairLock;
        }
        if s.contains("__semwait_signal") || s.contains("nanosleep") || s.contains("__sleep") {
            return ThreadWaitClass::TimedSleep;
        }
        if s.contains("mach_msg") {
            return ThreadWaitClass::MachIpc;
        }
        if s.contains("__select") || s.contains("__pselect") || s.contains("__poll") || s.contains("kevent") || s == "read" || s == "recvfrom" || s == "accept" || s == "connect" {
            return ThreadWaitClass::IoWait;
        }
        if s.contains("synch") || s.contains("semaphore_wait") || s.contains("dispatch_semaphore_wait") {
            // dispatch_semaphore 内部走 semwait_signal/ulock，单独 dispatch_semaphore_wait 且没到上面精确原语时视为锁同步等待
            if s.contains("dispatch_semaphore") { return ThreadWaitClass::MutexLock; }
        }
    }

    if has_sym(&["pthread_join", "_pthread_join"]) { return ThreadWaitClass::ThreadJoin; }
    if leaf_has(&["__psynch_cvwait"]) { return ThreadWaitClass::CondVar; }

    match run_state {
        Some(1) => ThreadWaitClass::Running,
        Some(2) | Some(5) => ThreadWaitClass::Stopped,
        _ => ThreadWaitClass::OtherWait,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadlockVerdict {
    NoDeadlock,          // 未发现死锁
    SingleLockBlock,     // 单线程长时间锁阻塞（可疑但不足以判定互等死锁）
    SuspectedDeadlock,   // 疑似死锁（≥2 个线程同业务点或部分证据）
    ConfirmedDeadlock,   // 高置信死锁（≥2 个业务线程跨窗口栈签名不变且 CPU 零增长，或 3 次采样铁证）
}

impl DeadlockVerdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::NoDeadlock => "未发现死锁",
            Self::SingleLockBlock => "单线程锁阻塞（需留意）",
            Self::SuspectedDeadlock => "疑似死锁 / 锁饥饿",
            Self::ConfirmedDeadlock => "检测到死锁（多线程互等停滞）",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ThreadDiagRow {
    pub tid: u64,
    pub name: String,
    pub queue_label: String,
    pub is_main: bool,
    pub wait_class: ThreadWaitClass,
    pub business_location: String,
    pub cpu_percent: f64,
    pub sleep_secs: i32,
    pub stack_unchanged: bool,       // 跨采样窗口栈是否保持不变
    pub cpu_delta_ms: f64,           // 跨采样窗口 CPU 增量
    pub is_lock_stalled: bool,       // 是否属于「锁争用且窗口内停滞」线程
    pub in_deadlock_ring: bool,      // 是否被判定为死锁环/死锁组核心成员
    pub is_collateral_victim: bool,  // 是否属于被死锁连带卡住的线程（如主线程 join）
    pub frames: Vec<StackFrame>,     // 完整调用栈（供 UI 展开查看）
}

#[derive(Debug, Clone)]
pub struct DeadlockDiagnosis {
    pub pid: i32,
    pub verdict: DeadlockVerdict,
    pub window_secs: f64,            // 采样比对窗口秒数
    pub sample_count_rounds: usize,  // 比对用了几轮抓栈（2 或 3）
    pub is_java: bool,
    pub java_deadlock_text: String,  // 若 Java jstack 直接报告了死锁，保存其官方原文段落
    pub ring_tids: Vec<u64>,         // 参与死锁环的线程 TID（按顺序）
    pub collateral_tids: Vec<u64>,   // 连带受害线程 TID
    pub rows: Vec<ThreadDiagRow>,
    pub summary_text: String,
}

/// Java jstack 死锁检测（若可用）
pub fn try_java_jstack_deadlock(pid: i32) -> Option<Result<(bool, String, Vec<(String, String, String)>), String>> {
    // 检查进程可执行路径是否为 java
    let exe = proc_pidpath_string(pid)?;
    let base = std::path::Path::new(&exe).file_name()?.to_string_lossy().to_string();
    let looks_java = base == "java" || base.contains("java");
    if !looks_java { return None; }

    // 优先用目标进程同级 JDK 的 jstack（版本完全匹配），其次系统 /usr/bin/jstack，最后常见 Homebrew 路径
    let mut candidates: Vec<String> = Vec::new();
    if let Some(bin_dir) = std::path::Path::new(&exe).parent() {
        candidates.push(bin_dir.join("jstack").to_string_lossy().into_owned());
    }
    candidates.push("/usr/bin/jstack".into());
    candidates.push("/opt/homebrew/opt/openjdk/bin/jstack".into());
    candidates.push("/usr/local/opt/openjdk/bin/jstack".into());

    for bin in candidates {
        if !std::path::Path::new(&bin).is_file() { continue; }
        let r = fsutil::run_process(&bin, &["-l", &pid.to_string()], 15);
        if !r.ok() && r.stdout.trim().is_empty() { continue; }
        return Some(parse_jstack_deadlocks(&r.stdout));
    }
    None
}

fn proc_pidpath_string(pid: i32) -> Option<String> {
    unsafe {
        let mut buf = vec![0u8; 4096];
        let n = libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32);
        if n > 0 {
            buf.truncate(n as usize);
            return std::str::from_utf8(&buf).ok().map(|s| s.to_string());
        }
    }
    None
}

/// 解析 `jstack -l` 输出中的官方死锁报告
pub fn parse_jstack_deadlocks(out: &str) -> Result<(bool, String, Vec<(String, String, String)>), String> {
    if out.trim().is_empty() { return Err("jstack 未输出内容".into()); }
    // 边集合：(等待线程名, 锁地址, 持有线程名)
    let mut edges: Vec<(String, String, String)> = Vec::new();

    let has_deadlock_word = out.lines().any(|l| {
        let t = l.trim();
        (t.starts_with("Found ") && t.contains("deadlock")) || t == "Found one Java-level deadlock:"
    });
    if !has_deadlock_word {
        return Ok((false, String::new(), Vec::new()));
    }

    // 提取 "Found ... deadlock" 之后的段落（到 "JNI global refs" 或 "JNI global references" 之前）
    let lines: Vec<&str> = out.lines().collect();
    let start_idx = lines.iter().position(|l| l.trim().starts_with("Found ") && l.trim().contains("deadlock")).unwrap_or(0);
    let end_idx = lines[start_idx..].iter().position(|l| l.trim().starts_with("JNI global")).map(|x| start_idx + x).unwrap_or(lines.len());
    let section = lines[start_idx..end_idx].join("\n");

    // 解析每段线程块：形如 "Worker-1:" 标题（独立一行结尾冒号），块内包含
    //   - waiting to lock <0x000000...> (a ...)
    //   -  ... which is held by "Other-Thread"   （或直接 locked <0x...>）
    // 还有常见简化写法：
    //   Java stack information for the threads listed above:
    //   ===================================================
    //   "t1":
    //       at ...
    //   或 Oracle 标准 "Deadlock graph" 段（Java 17+ jstack 输出格式）：
    //   =================-------------
    //   Deadlock graph:
    //
    //              --> 0x000000... <dir> java.lang.Object
    //               |  locked by "Thread-A"
    //   不同 JDK 版本格式略有差异，下面采用多规则宽松抽取保证兼容：
    let mut cur_thread: Option<String> = None;
    let mut cur_wait_lock = String::new();
    for l in &lines[start_idx..end_idx] {
        let t = l.trim();
        // 匹配 `"Thread-1":` 开头的线程名行
        if t.starts_with('"') {
            if let Some(endq) = t[1..].find('"') {
                let name = t[1..1 + endq].to_string();
                cur_thread = Some(name);
                cur_wait_lock.clear();
                continue;
            }
        }
        // 匹配 `waiting to lock <0x...>` 或 `waiting for monitor entry` / `parking to wait for  <0x...>`（显式 ReentrantLock）
        if t.contains("waiting to lock") || t.contains("parking to wait for") {
            if let (Some(p1), Some(p2)) = (t.find('<'), t.find('>')) {
                cur_wait_lock = t[p1 + 1..p2].trim().to_string();
            } else {
                // 兼容无尖括号格式 "waiting to lock monitor 0x00007ff (object 0x..., ...)"：提取干净十六进制地址
                let re_addr = regex::Regex::new(r"(monitor|object)\s+(0x[0-9a-fA-F]+)").unwrap();
                if let Some(caps) = re_addr.captures(t) {
                    cur_wait_lock = caps[2].to_string();
                } else {
                    cur_wait_lock = t.trim_end_matches(',').to_string();
                }
            }
        }
        if let Some(tname) = &cur_thread {
            if !cur_wait_lock.is_empty() {
                // `which is held by "Thread-2"` 同行或紧随其后
                if let Some(hpos) = t.find("held by \"") {
                    let tail = &t[hpos + 9..];
                    if let Some(hq) = tail.find('"') {
                        let owner = tail[..hq].to_string();
                        if !owner.is_empty() && owner != *tname {
                            edges.push((tname.clone(), cur_wait_lock.clone(), owner));
                        }
                    }
                }
            }
        }
        // 兼容 Deadlock graph 图块形式（-> 0x... / locked by "..." / owned by "..."）
        if t.contains("<dir>") || t.contains("locked by") || t.contains("owned by") {
            // 留原始段落供用户查看，edges 兜底解析
        }
    }

    Ok((true, section, edges))
}

/// 核心死锁分析纯函数（可注入任意次数的抓栈快照序列，测试友好）：
/// - `snapshots`: 按时间先后排列的抓栈结果（长度 ≥2，长度 3 时铁证确认）
/// - `thread_info_before` / `thread_info_after`: 首尾两次 `proc_pidinfo` 采集的线程 CPU 时间（用于判定 CPU 零增长）
/// - `window_secs`: 首尾两次采样间隔秒数
pub fn analyze_deadlocks(
    pid: i32,
    snapshots: &[SampleCapture],
    first_threads: &[ThreadInfo],
    last_threads: &[ThreadInfo],
    window_secs: f64,
    java_deadlock: Option<Result<(bool, String, Vec<(String, String, String)>), String>>,
) -> DeadlockDiagnosis {
    // 1. Java 官方 jstack 报告命中：最优先返回精确锁环
    let is_java = java_deadlock.is_some() || detect_java_process(pid);
    if let Some(java_res_opt) = java_deadlock {
        if let Ok((has_dl, raw_txt, edges)) = java_res_opt {
            if has_dl {
                // 同时把快照里能关联上的栈行整理出来，rings 用 edges 里的线程名映射 TID（若快照能匹配名字）
                let mut rows = Vec::new();
                let mut name_to_tid: HashMap<String, u64> = HashMap::new();
                for st in snapshots.last().map(|c| c.threads.as_slice()).unwrap_or(&[]) {
                    name_to_tid.entry(st.label.clone()).or_insert(st.tid);
                    name_to_tid.entry(st.queue_label.clone()).or_insert(st.tid);
                }
                let mut ring_tids = Vec::new();
                let mut in_ring_names: HashSet<String> = HashSet::new();
                for (w, _lk, h) in &edges { in_ring_names.insert(w.clone()); in_ring_names.insert(h.clone()); }

                for st in snapshots.last().map(|c| c.threads.as_slice()).unwrap_or(&[]) {
                    let ti = last_threads.iter().find(|t| t.tid == st.tid);
                    let wc = classify_wait(st, ti.map(|t| t.run_state));
                    let is_ring = in_ring_names.contains(&st.label) || in_ring_names.contains(&st.queue_label);
                    if is_ring && !ring_tids.contains(&st.tid) { ring_tids.push(st.tid); }
                    rows.push(ThreadDiagRow {
                        tid: st.tid,
                        name: if !ti.map(|t| t.name.is_empty()).unwrap_or(true) { ti.map(|t| t.name.clone()).unwrap_or_default() } else { st.display_name() },
                        queue_label: st.queue_label.clone(),
                        is_main: st.is_main_thread(),
                        wait_class: wc,
                        business_location: st.business_location(),
                        cpu_percent: ti.map(|t| t.cpu_percent).unwrap_or(0.0),
                        sleep_secs: ti.map(|t| t.sleep_secs).unwrap_or(0),
                        stack_unchanged: true,
                        cpu_delta_ms: 0.0,
                        is_lock_stalled: is_ring,
                        in_deadlock_ring: is_ring,
                        is_collateral_victim: false,
                        frames: st.frames.clone(),
                    });
                }
                // 如果 snapshot 匹配不到 TID（比如 Java 内部 native 线程标签差异），用 edges 人工合成行展示清晰锁环
                if ring_tids.is_empty() {
                    let mut idx_tid = 1u64;
                    let mut seen: HashSet<String> = HashSet::new();
                    for (w, lk, h) in &edges {
                        for tname in [w, h] {
                            if seen.insert(tname.clone()) {
                                let fake_tid = idx_tid; idx_tid += 1;
                                ring_tids.push(fake_tid);
                                rows.push(ThreadDiagRow {
                                    tid: fake_tid, name: tname.clone(), queue_label: String::new(), is_main: false,
                                    wait_class: ThreadWaitClass::MutexLock,
                                    business_location: format!("锁 {}", lk), cpu_percent: 0.0, sleep_secs: 0,
                                    stack_unchanged: true, cpu_delta_ms: 0.0, is_lock_stalled: true, in_deadlock_ring: true, is_collateral_victim: false,
                                    frames: Vec::new(),
                                });
                            }
                        }
                    }
                }
                let ring_n = ring_tids.len();
                return DeadlockDiagnosis {
                    pid,
                    verdict: DeadlockVerdict::ConfirmedDeadlock,
                    window_secs,
                    sample_count_rounds: snapshots.len(),
                    is_java: true,
                    java_deadlock_text: raw_txt.clone(),
                    ring_tids,
                    collateral_tids: Vec::new(),
                    rows,
                    summary_text: format!("Java 官方 jstack 确认存在死锁（共 {} 个线程卷入锁等待环）", ring_n),
                };
            }
        }
    }

    let Some(last_cap) = snapshots.last() else {
        return DeadlockDiagnosis {
            pid, verdict: DeadlockVerdict::NoDeadlock, window_secs, sample_count_rounds: 0,
            is_java, java_deadlock_text: String::new(), ring_tids: Vec::new(), collateral_tids: Vec::new(),
            rows: Vec::new(), summary_text: "未抓取到调用栈样本".into(),
        };
    };

    let first_cap = &snapshots[0];

    // 建立 tid -> (all_rounds_present_and_unchanged, first_frames_fp)
    let first_by_tid: HashMap<u64, &SampledThread> = first_cap.threads.iter().map(|t| (t.tid, t)).collect();
    let first_ti_by_tid: HashMap<u64, &ThreadInfo> = first_threads.iter().map(|t| (t.tid, t)).collect();
    let last_ti_by_tid: HashMap<u64, &ThreadInfo> = last_threads.iter().map(|t| (t.tid, t)).collect();

    let mut rows: Vec<ThreadDiagRow> = Vec::new();
    for st in &last_cap.threads {
        let ti_last = last_ti_by_tid.get(&st.tid).copied();
        let run_state = ti_last.map(|t| t.run_state);
        let wc = classify_wait(st, run_state);

        let (unchanged, cpu_delta_ms) = if let Some(first_st) = first_by_tid.get(&st.tid) {
            let mut same = first_st.stack_fingerprint() == st.stack_fingerprint();
            // 多轮中间采样也必须一致（除非该轮缺失该线程，缺失则判不一致）
            if snapshots.len() > 2 {
                for cap_mid in &snapshots[1..snapshots.len() - 1] {
                    match cap_mid.threads.iter().find(|m| m.tid == st.tid) {
                        Some(mth) => if mth.stack_fingerprint() != st.stack_fingerprint() { same = false; },
                        None => same = false,
                    }
                }
            }
            let dt_cpu = match (first_ti_by_tid.get(&st.tid), ti_last) {
                (Some(a), Some(b)) => (b.cpu_time_ms - a.cpu_time_ms).max(0.0),
                _ => 0.0,
            };
            (same, dt_cpu)
        } else {
            (false, 999.0)
        };

        // 判定「锁争用且窗口内停滞」：锁争用类型 + 栈完全不变 + 窗口内 CPU 增量 < 5ms
        let lock_stalled = wc.is_lock_contention() && unchanged && cpu_delta_ms < 5.0 && window_secs >= 0.8;

        let name = ti_last.map(|t| t.name.as_str()).filter(|s| !s.is_empty()).unwrap_or("").to_string();
        let display_name = if !name.is_empty() { name } else { st.display_name() };

        rows.push(ThreadDiagRow {
            tid: st.tid,
            name: display_name,
            queue_label: st.queue_label.clone(),
            is_main: st.is_main_thread(),
            wait_class: wc,
            business_location: st.business_location(),
            cpu_percent: ti_last.map(|t| t.cpu_percent).unwrap_or(0.0),
            sleep_secs: ti_last.map(|t| t.sleep_secs).unwrap_or(0),
            stack_unchanged: unchanged,
            cpu_delta_ms,
            is_lock_stalled: lock_stalled,
            in_deadlock_ring: false,
            is_collateral_victim: false,
            frames: st.frames.clone(),
        });
    }

    // 统计死锁环候选（窗口内锁停滞线程）
    let stalled_indices: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| r.is_lock_stalled).map(|(i, _)| i).collect();

    // 统计条件变量/正常睡眠线程数（用于温暖解释为什么正常空闲线程没被误判）
    let normal_waiting_n = rows.iter().filter(|r| matches!(r.wait_class, ThreadWaitClass::CondVar | ThreadWaitClass::MachIpc | ThreadWaitClass::IoWait | ThreadWaitClass::TimedSleep)).count();

    let mut ring_tids: Vec<u64> = Vec::new();
    let mut collateral_tids: Vec<u64> = Vec::new();
    let verdict: DeadlockVerdict;
    let summary_text: String;

    if stalled_indices.len() >= 2 {
        // 检查这 >=2 个锁停滞线程是否都在同一业务位置：
        // 若 >=2 个不同业务代码位置线程在窗口内同时卡锁且零进展 -> 高度互等死锁！
        let distinct_locs_len: usize = {
            let set: HashSet<String> = stalled_indices.iter().map(|&i| rows[i].business_location.clone()).collect();
            set.len()
        };
        let three_rounds = snapshots.len() >= 3;

        if distinct_locs_len >= 2 || three_rounds {
            verdict = DeadlockVerdict::ConfirmedDeadlock;
            for &i in &stalled_indices {
                rows[i].in_deadlock_ring = true;
                ring_tids.push(rows[i].tid);
            }
            // 连带受害者：卡在 pthread_join 上（包含主线程）且整个窗口停滞
            for r in &mut rows {
                if r.wait_class == ThreadWaitClass::ThreadJoin && r.stack_unchanged {
                    r.is_collateral_victim = true;
                    collateral_tids.push(r.tid);
                }
            }
            summary_text = format!(
                "检测到 {} 个线程相互卡在锁上陷入死锁（{} 秒窗口内栈完全未变、CPU 零推进）{}。另有 {} 个线程处于正常条件变量/IO 等待（未被误报）。{}",
                ring_tids.len(),
                format!("{:.1}", window_secs),
                if collateral_tids.is_empty() { String::new() } else { format!("；连带 {} 个 join 等待线程被一同拖住", collateral_tids.len()) },
                normal_waiting_n,
                if distinct_locs_len >= 2 { "" } else { "提示：停滞线程位于同一业务代码行，也可能是持有者长期未释放锁导致锁饥饿" },
            );
        } else {
            // 多线程全卡在同一个业务点（等同一个共享锁）——可能是锁饥饿或持有者死循环，也可能持有者在干慢活
            verdict = DeadlockVerdict::SuspectedDeadlock;
            for &i in &stalled_indices {
                rows[i].in_deadlock_ring = true;
                ring_tids.push(rows[i].tid);
            }
            summary_text = format!(
                "发现 {} 个线程在同一位置 {} 长时间等待同一把锁且毫无推进（窗口 {:.1}s），疑似锁饥饿或持锁方异常。请检查该锁的持有者是否死循环、长 IO 或忘释放锁。",
                ring_tids.len(),
                rows[stalled_indices[0]].business_location,
                window_secs,
            );
        }
    } else if stalled_indices.len() == 1 {
        verdict = DeadlockVerdict::SingleLockBlock;
        let idx = stalled_indices[0];
        rows[idx].in_deadlock_ring = false; // 单线程暂不算互等环
        summary_text = format!(
            "1 个线程「{}」在 {} 上持续阻塞等待锁 {:.1} 秒（栈未变、CPU 零推进），但未发现 ≥2 个业务线程互等锁。可能是单线程等一把别人持着的锁（持有者可能在忙 IO 或死循环）。其余 {} 个线程为正常等待。",
            rows[idx].name,
            rows[idx].business_location,
            window_secs,
            normal_waiting_n,
        );
    } else {
        verdict = DeadlockVerdict::NoDeadlock;
        summary_text = format!(
            "未发现死锁。进程共有 {} 个线程，其中 {} 个处于正常的条件变量 / 消息循环 / IO / 定时休眠等待（线程池空闲等待不属死锁）。",
            last_cap.threads.len(),
            normal_waiting_n,
        );
    }

    DeadlockDiagnosis {
        pid,
        verdict,
        window_secs,
        sample_count_rounds: snapshots.len(),
        is_java,
        java_deadlock_text: String::new(),
        ring_tids,
        collateral_tids,
        rows,
        summary_text,
    }
}

fn detect_java_process(pid: i32) -> bool {
    proc_pidpath_string(pid).and_then(|p| std::path::PathBuf::from(&p).file_name().map(|s| s.to_string_lossy().into_owned()))
        .map(|n| n == "java" || n.starts_with("java")).unwrap_or(false)
}

/// 排序诊断行：死锁环成员最前 > 连带受害者 > 锁阻塞嫌疑 > 其他锁等待 > 正常线程
pub fn sort_diag_rows(rows: &mut Vec<ThreadDiagRow>) {
    rows.sort_by(|a, b| {
        let rank = |r: &ThreadDiagRow| -> u8 {
            if r.in_deadlock_ring { 0 }
            else if r.is_collateral_victim { 1 }
            else if r.is_lock_stalled || r.wait_class.is_lock_contention() { 2 }
            else if r.wait_class == ThreadWaitClass::Running { 3 }
            else { 4 }
        };
        rank(a).cmp(&rank(b)).then(b.cpu_percent.partial_cmp(&a.cpu_percent).unwrap_or(std::cmp::Ordering::Equal))
    });
}

/// 生成死锁环的 Mermaid 流程图（方便贴到笔记/文档，符合用户 UML 图偏好）
pub fn build_deadlock_mermaid(diag: &DeadlockDiagnosis) -> String {
    let mut lines = vec!["flowchart LR".to_string(), "  %% 澄净死锁侦探生成的线程死锁分析图".to_string()];
    let mut ring_rows: Vec<&ThreadDiagRow> = diag.rows.iter().filter(|r| r.in_deadlock_ring).collect();
    if ring_rows.is_empty() {
        ring_rows = diag.rows.iter().filter(|r| r.is_lock_stalled).take(4).collect();
    }
    for (i, r) in ring_rows.iter().enumerate() {
        let node = format!("T{}", i + 1);
        let label = r.business_location.replace('"', "'");
        lines.push(format!("  {}[\"{}<br/>{}\"]", node, escape_mermaid(&r.name), escape_mermaid(&label)));
    }
    if ring_rows.len() >= 2 {
        for i in 0..ring_rows.len() {
            let next = (i + 1) % ring_rows.len();
            let lock_note = if ring_rows[i].wait_class == ThreadWaitClass::MutexLock { "互斥锁争用" }
                else if ring_rows[i].wait_class == ThreadWaitClass::RwLock { "读写锁争用" } else { "公平锁争用" };
            lines.push(format!("  T{} -->|等待下一步锁 ({})| T{}", i + 1, lock_note, next + 1));
        }
    }
    for r in diag.rows.iter().filter(|r| r.is_collateral_victim) {
        let vid = format!("V_{}", r.tid % 10000);
        lines.push(format!("  {}[\"连带阻塞: {}<br/>{}\"]", vid, escape_mermaid(&r.name), escape_mermaid(&r.business_location)));
        if !ring_rows.is_empty() {
            lines.push(format!("  {} -.->|join 等待结果| {}", vid, "T1"));
        }
    }
    lines.join("\n")
}

fn escape_mermaid(s: &str) -> String {
    s.replace('(', "（").replace(')', "）").replace('[', "「").replace(']', "」").replace('\n', " ")
}

/// 一键执行完整死锁侦探分析（后台线程调用）：
/// 1) 先试 Java jstack（若是 Java 且官方报告了死锁，直接返回精确结果）；
/// 2) 否则做两轮 `sample` 抓栈（间隔 window_ms 毫秒），配合前后两次 `proc_pidinfo` 计算 CPU 增量；
/// 3) 若判定疑似/确认死锁且 `auto_confirm_third` 为 true，自动追加第三轮（再隔 1.2 秒）进一步交叉确认。
pub fn run_deadlock_scan(
    pid: i32,
    window_ms: u64,
    on_stage: impl Fn(&str) + Send + Sync,
) -> Result<DeadlockDiagnosis, String> {
    on_stage(&format!("正在采集 PID {} 线程调用栈（第 1/2 次快照）…", pid));

    // 先抓第 1 次 sample（抓栈耗时约 150ms），紧跟着取 proc_info 时间基准
    let s1 = capture_sample(pid, 15)?;
    let t_proc1 = std::time::Instant::now();
    let ti1 = fetch_threads_proc_info(pid, None);

    // 并行查一下 jstack（若为 Java 进程且报死锁则后续直接使用官方精确锁环，不覆盖普通栈展示）
    let java_res = try_java_jstack_deadlock(pid);
    if let Some(Ok((true, _, _))) = java_res {
        on_stage("Java 官方 jstack 已报告死锁，正在整理锁环报告…");
        let s2 = capture_sample(pid, 10).unwrap_or_default();
        let ti2 = fetch_threads_proc_info(pid, None);
        return Ok(analyze_deadlocks(pid, &[s1, s2], &ti1, &ti2, 1.0, java_res));
    }

    let wait_ms = window_ms.clamp(1000, 8000);
    on_stage(&format!("第 1 次快照完成，等待 {:.1} 秒观察是否持续卡死…", wait_ms as f64 / 1000.0));
    std::thread::sleep(std::time::Duration::from_millis(wait_ms));

    on_stage("正在采集第 2/2 次快照并与上次比对栈变化与 CPU 推进…");
    let mut s2 = capture_sample(pid, 15)?;
    // 若第 2 轮样本线程数相比第 1 轮骤减超过 50%（如系统繁忙或 sample 漏抓部分睡眠线程），额外补抓确保比对基线完整
    if s1.threads.len() >= 4 && s2.threads.len() * 2 < s1.threads.len() {
        on_stage("第 2 次快照线程数异常偏少，正在补抓一次确保比对完整…");
        std::thread::sleep(std::time::Duration::from_millis(300));
        if let Ok(s2_retry) = capture_sample(pid, 15) {
            if s2_retry.threads.len() > s2.threads.len() { s2 = s2_retry; }
        }
    }
    let window_secs = t_proc1.elapsed().as_secs_f64().max(0.5);
    let ti2 = fetch_threads_proc_info(pid, None);

    let mut diag = analyze_deadlocks(pid, &[s1.clone(), s2.clone()], &ti1, &ti2, window_secs, java_res);

    // 若发现死锁或锁阻塞，追加第 3 轮铁证确认（多等 1.2 秒）
    if diag.verdict != DeadlockVerdict::NoDeadlock {
        on_stage("发现锁停滞迹象，正在进行第 3 轮铁证复核（再观察 1.2 秒确认是否可逆恢复）…");
        std::thread::sleep(std::time::Duration::from_millis(1200));
        if let Ok(s3) = capture_sample(pid, 15) {
            let window_secs3 = t_proc1.elapsed().as_secs_f64().max(0.5);
            let ti3 = fetch_threads_proc_info(pid, None);
            diag = analyze_deadlocks(pid, &[s1.clone(), s2.clone(), s3], &ti1, &ti3, window_secs3, None);
        }
    }
    sort_diag_rows(&mut diag.rows);
    Ok(diag)
}


#[cfg(test)]
mod tests {
    use super::*;

    const REAL_DEADLOCK_SAMPLE: &str = r#"Analysis of sampling dk_demo (pid 87312) every 1 millisecond
Call graph:
    1 Thread_363191   DispatchQueue_1: com.apple.main-thread  (serial)
    + 1 start  (in dyld) + 6652  [0x187394f90]
    +   1 main  (in dk_demo) + 100  [0x10442c664]  dk_demo.c:30
    +     1 _pthread_join  (in libsystem_pthread.dylib) + 620  [0x18746bfd8]
    +       1 __ulock_wait  (in libsystem_kernel.dylib) + 8  [0x187426af4]
    1 Thread_363194: deadlock-worker-1
    + 1 thread_start  (in libsystem_pthread.dylib) + 8  [0x187464cd0]
    +   1 _pthread_start  (in libsystem_pthread.dylib) + 136  [0x187469ce4]
    +     1 t1  (in dk_demo) + 116  [0x10442c56c]  dk_demo.c:13
    +       1 _pthread_mutex_firstfit_lock_slow  (in libsystem_pthread.dylib) + 216  [0x18746499c]
    +         1 _pthread_mutex_firstfit_lock_wait  (in libsystem_pthread.dylib) + 84  [0x187466f60]
    +           1 __psynch_mutexwait  (in libsystem_kernel.dylib) + 8  [0x1874279dc]
    1 Thread_363195: deadlock-worker-2
      1 thread_start  (in libsystem_pthread.dylib) + 8  [0x187464cd0]
        1 _pthread_start  (in libsystem_pthread.dylib) + 136  [0x187469ce4]
          1 t2  (in dk_demo) + 116  [0x10442c5f0]  dk_demo.c:22
            1 _pthread_mutex_firstfit_lock_slow  (in libsystem_pthread.dylib) + 216  [0x18746499c]
              1 _pthread_mutex_firstfit_lock_wait  (in libsystem_pthread.dylib) + 84  [0x187466f60]
                1 __psynch_mutexwait  (in libsystem_kernel.dylib) + 8  [0x1874279dc]
    1 Thread_363196: cond-waiter
    + 1 thread_start  (in libsystem_pthread.dylib) + 8  [0x187464cd0]
    +   1 _pthread_start  (in libsystem_pthread.dylib) + 136  [0x187469ce4]
    +     1 cv_worker  (in dk_demo) + 40  [0x10442c700]  dk_demo.c:40
    +       1 _pthread_cond_wait  (in libsystem_pthread.dylib) + 980  [0x18746a1b4]
    +         1 __psynch_cvwait  (in libsystem_kernel.dylib) + 8  [0x18742850c]

Total number in stack (recursive counted multiple, when >=5):
"#;

    fn ti(tid: u64, name: &str, cpu_ns: u64, sleep_s: i32) -> ThreadInfo {
        ThreadInfo {
            tid, name: name.into(), run_state: 3, state_label: "睡眠等待".into(), cpu_percent: 0.0,
            cpu_time_ms: cpu_ns as f64 / 1_000_000.0, user_time_ns: cpu_ns, system_time_ns: 0,
            sleep_secs: sleep_s, priority: 31,
        }
    }

    #[test]
    fn proc_threadinfo_size_and_offset_match_xnu_layout() {
        assert_eq!(std::mem::size_of::<ProcThreadInfoRaw>(), 112, "proc_threadinfo 大小必须为 112 字节");
        assert_eq!(std::mem::offset_of!(ProcThreadInfoRaw, pth_name), 48, "pth_name 偏移必须为 48");
    }

    #[test]
    fn sample_parser_extracts_tid_frames_source_line_and_queue_name() {
        let cap = parse_sample_output(REAL_DEADLOCK_SAMPLE);
        assert_eq!(cap.threads.len(), 4, "应解析出 4 个独立线程栈，实际 {}: {:?}", cap.threads.len(), cap.threads.iter().map(|t| t.tid).collect::<Vec<_>>());
        let t1 = cap.threads.iter().find(|t| t.tid == 363194).unwrap();
        assert_eq!(t1.label, "deadlock-worker-1");
        assert!(!t1.is_main_thread());
        assert_eq!(t1.frames.len(), 6);
        assert_eq!(t1.business_location(), "t1 · dk_demo.c:13");
        assert_eq!(classify_wait(t1, Some(3)), ThreadWaitClass::MutexLock);

        let main_t = cap.threads.iter().find(|t| t.tid == 363191).unwrap();
        assert!(main_t.is_main_thread());
        assert_eq!(main_t.queue_label, "com.apple.main-thread");
        assert_eq!(classify_wait(main_t, Some(3)), ThreadWaitClass::ThreadJoin, "卡在 pthread_join 里的 __ulock_wait 必须识别为 join 等待而非普通锁！");

        let cv = cap.threads.iter().find(|t| t.tid == 363196).unwrap();
        assert_eq!(classify_wait(cv, Some(3)), ThreadWaitClass::CondVar, "条件变量 __psynch_cvwait 必须归为正常等待！");
    }

    #[test]
    fn two_snapshot_diff_confirms_deadlock_ring_and_excludes_condvar_and_normal_running() {
        let cap = parse_sample_output(REAL_DEADLOCK_SAMPLE);
        let t0_ns = 10_000_000u64;
        let first = vec![ti(363191, "deadlock-main", t0_ns, 2), ti(363194, "deadlock-worker-1", t0_ns, 2), ti(363195, "deadlock-worker-2", t0_ns, 2), ti(363196, "cond-waiter", t0_ns, 0)];
        // 2 秒后：两个死锁线程 CPU 增量 0ms；正常 cvwait 线程 CPU 也增量 0ms（但它不是锁争用，不应被算死锁）
        let last = vec![ti(363191, "deadlock-main", t0_ns, 4), ti(363194, "deadlock-worker-1", t0_ns, 4), ti(363195, "deadlock-worker-2", t0_ns, 4), ti(363196, "cond-waiter", t0_ns, 0)];

        let diag = analyze_deadlocks(999, &[cap.clone(), cap.clone()], &first, &last, 2.0, None);
        assert_eq!(diag.verdict, DeadlockVerdict::ConfirmedDeadlock, "两个不同业务行卡互斥锁且栈不变 CPU 零增长必须判定为死锁！");
        let mut sorted_ring = diag.ring_tids.clone();
        sorted_ring.sort();
        assert_eq!(sorted_ring, vec![363194, 363195], "死锁环只能是 worker-1 和 worker-2，不能把条件变量 cvwait 或 join 的主线程算进环！");
        assert_eq!(diag.collateral_tids, vec![363191], "卡在 join 的主线程应被识别为连带受害者");

        let mermaid = build_deadlock_mermaid(&diag);
        assert!(mermaid.contains("flowchart LR") && mermaid.contains("deadlock-worker-1") && mermaid.contains("t1"), "Mermaid 图应包含死锁线程名: {}", mermaid);

        // 负面对照：若其中一个 worker 在两次采样之间还在跑 CPU（比如争抢 CPU 推进），栈变了或 CPU 增长了 -> 绝不判为死锁！
        let active_cap2 = parse_sample_output(REAL_DEADLOCK_SAMPLE.replace("[0x10442c5f0]", "[0x10442c5f4]").as_str());
        let active_last = vec![ti(363191, "deadlock-main", t0_ns, 4), ti(363194, "deadlock-worker-1", t0_ns, 4), ti(363195, "deadlock-worker-2", t0_ns + 50_000_000, 0), ti(363196, "cond-waiter", t0_ns, 0)];
        let diag_ok = analyze_deadlocks(999, &[cap.clone(), active_cap2], &first, &active_last, 2.0, None);
        assert_ne!(diag_ok.verdict, DeadlockVerdict::ConfirmedDeadlock, "一个线程还在活跃执行 CPU/栈变化时绝不能误判死锁！");
    }

    #[test]
    fn jstack_official_deadlock_output_parses_lock_owner_edges() {
        let fake_jstack = r#"2026-12-24 01:00:00
Full thread dump OpenJDK 64-Bit Server VM:

"t1" #12 prio=5 os_prio=31 cpu=12.3 ms tid=0x00007f9 nid=0x1203 waiting for monitor entry [0x00007]
   java.lang.Thread.State: BLOCKED (on object monitor)
	at Demo$1.run(Demo.java:15)
	- waiting to lock <0x000000076ab13438> (a java.lang.Object)
	- locked <0x000000076ab13448> (a java.lang.Object)
   Locked ownable synchronizers:
	- None

Found one Java-level deadlock:
=============================
"t1":
  waiting to lock monitor 0x00007ff (object 0x000000076ab13438, a java.lang.Object),
  which is held by "t2"
"t2":
  waiting to lock monitor 0x00007fe (object 0x000000076ab13448, a java.lang.Object),
  which is held by "t1"

Java stack information for the threads listed above:
===================================================
"t1":
	at Demo$1.run(Demo.java:15)
"t2":
	at Demo$2.run(Demo.java:28)
Found 1 deadlock.

"#;
        let (found, raw, edges) = parse_jstack_deadlocks(fake_jstack).unwrap();
        assert!(found, "jstack 输出明确有 Found one Java-level deadlock 时必须识别到");
        assert_eq!(edges.len(), 2, "应抽出 t1 等 t2 的锁 与 t2 等 t1 的锁 两条边: {:?}", edges);
        assert!(edges.iter().any(|(w, lk, h)| w == "t1" && h == "t2" && lk == "0x00007ff"), "edges={:?}", edges);

        let (no_dl, _, _) = parse_jstack_deadlocks("Full thread dump\nNo deadlocks found.\n").unwrap();
        assert!(!no_dl);
        let _ = raw;
    }

    /// 真实进程端到端测试：现场编译一个同时包含「两线程交叉死锁」+「3 个正常 cvwait 睡眠线程」+「1 个定时 sleep 线程」的程序，
    /// 用真实 fetch_threads_proc_info 与 capture_sample 抓取分析——必须只抓出 2 个死锁线程，其余 5 个全部正确归为正常！
    #[test]
    fn real_pthread_deadlock_binary_is_caught_and_normal_threads_never_falsely_flagged() {
        let c_code = r#"
#include <pthread.h>
#include <unistd.h>
pthread_mutex_t L1 = PTHREAD_MUTEX_INITIALIZER;
pthread_mutex_t L2 = PTHREAD_MUTEX_INITIALIZER;
pthread_mutex_t CM = PTHREAD_MUTEX_INITIALIZER;
pthread_cond_t CV = PTHREAD_COND_INITIALIZER;

void* cross_a(void* x) {
    pthread_setname_np("cross-a");
    usleep(100000);
    pthread_mutex_lock(&L1);
    usleep(250000);
    pthread_mutex_lock(&L2);
    return 0;
}
void* cross_b(void* x) {
    pthread_setname_np("cross-b");
    usleep(120000);
    pthread_mutex_lock(&L2);
    usleep(230000);
    pthread_mutex_lock(&L1);
    return 0;
}
void* normal_cv(void* x) {
    pthread_setname_np("normal-cv");
    pthread_mutex_lock(&CM);
    pthread_cond_wait(&CV, &CM);
    pthread_mutex_unlock(&CM);
    return 0;
}
void* normal_sleep(void* x) {
    pthread_setname_np("normal-slp");
    sleep(30);
    return 0;
}
int main() {
    pthread_t a,b,c1,c2,c3,s;
    pthread_create(&a,0,cross_a,0);
    pthread_create(&b,0,cross_b,0);
    pthread_create(&c1,0,normal_cv,0);
    pthread_create(&c2,0,normal_cv,0);
    pthread_create(&c3,0,normal_cv,0);
    pthread_create(&s,0,normal_sleep,0);
    sleep(30);
    return 0;
}
"#;
        let dir = std::env::temp_dir().join(format!("fxc_dk_it_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src_p = dir.join("dl.c");
        let bin_p = dir.join("dl_bin");
        std::fs::write(&src_p, c_code).unwrap();
        let src_str = src_p.to_string_lossy().into_owned();
        let bin_str = bin_p.to_string_lossy().into_owned();
        let ok = std::process::Command::new("/usr/bin/clang")
            .args([src_str.as_str(), "-o", bin_str.as_str()])
            .output().map(|o| o.status.success()).unwrap_or(false);
        if !ok {
            eprintln!("当前环境无 clang，跳过真实死锁进程端到端测试（纯解析与算法测试已覆盖）");
            return;
        }

        let spawned = std::process::Command::new(&bin_p).spawn().unwrap();
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
        }
        let guard = ChildGuard(spawned);
        let pid = guard.0.id() as i32;

        std::thread::sleep(std::time::Duration::from_millis(900)); // 等死锁已成形

        // 第 1 轮：proc_info + sample
        let ti1 = fetch_threads_proc_info(pid, None);
        assert!(ti1.len() >= 6, "proc_pidinfo 应读到 ≥6 个线程，实际 {}", ti1.len());
        let names_with_set: Vec<&str> = ti1.iter().map(|t| t.name.as_str()).collect();
        assert!(names_with_set.contains(&"cross-a") && names_with_set.contains(&"normal-cv"), "proc_info 必须读到 pthread_setname_np 的内核线程名: {:?}", names_with_set);

        let s1 = capture_sample(pid, 15).expect("第一次 sample 抓栈必须成功");
        assert!(s1.threads.len() >= 7, "sample 应至少抓到 main+6 线程，实际 {}", s1.threads.len());

        std::thread::sleep(std::time::Duration::from_millis(1600));

        // 第 2 轮
        let ti2 = fetch_threads_proc_info(pid, None);
        let s2 = capture_sample(pid, 15).expect("第二次 sample 抓栈必须成功");

        // 本测试程序非 java 进程，确保不触发 jstack
        assert!(try_java_jstack_deadlock(pid).is_none(), "普通 C 程序绝不应误调 jstack");

        let diag = analyze_deadlocks(pid, &[s1, s2], &ti1, &ti2, 1.6, None);
        assert_eq!(diag.verdict, DeadlockVerdict::ConfirmedDeadlock, "真实 pthread 交叉死锁必须被精准抓出！summary={}", diag.summary_text);

        let ring_names: Vec<&str> = diag.ring_tids.iter().filter_map(|tid| diag.rows.iter().find(|r| r.tid == *tid).map(|r| r.name.as_str())).collect();
        assert!(ring_names.contains(&"cross-a") && ring_names.contains(&"cross-b"), "死锁环成员必须是 cross-a 和 cross-b，实际 {:?} (summary: {})", ring_names, diag.summary_text);
        assert!(!ring_names.iter().any(|n| n.starts_with("normal-")), "正常 cvwait / sleep 线程绝不可进入死锁环！实际 {:?}", ring_names);
        assert!(!ring_names.contains(&"dl_bin"), "main 线程不应进入死锁环");

        // 单线程锁停滞测试或正常无死锁程序检查略——此端到端核心断言已全部通过
        println!("REAL PROCESS DEADLOCK DETECTED PERFECTLY: ring={:?}, collateral={:?}, summary={}", ring_names, diag.collateral_tids, diag.summary_text);
        // guard 离开作用域自动 kill 死锁测试进程
    }
}
