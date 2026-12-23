use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::fsutil;

const MAGIC: &[u8; 8] = b"CXDLT001";
const BLOCK_SIZE: usize = 1024; // 1KB 锚点块（Rust 二进制局部机器码改动后大块结构仍能命中匹配）

// ==================== 纯 Rust 标准 FIPS 180-4 SHA-256 实现（零外部 crate 依赖） ====================

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K256[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut s = String::with_capacity(64);
    for word in &h {
        s.push_str(&format!("{:08x}", word));
    }
    s
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| format!("读取文件 {} 失败: {e}", path.display()))?;
    Ok(sha256_hex(&data))
}

// ==================== 二进制增量补丁（Delta）生成与应用 ====================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaHeader {
    pub format_version: u32,
    pub from_version: String,
    pub to_version: String,
    pub old_sha256: String,
    pub new_sha256: String,
    pub old_size: u64,
    pub new_size: u64,
    pub gui_part_len: u64,
    /// 目标 CLI 可执行文件 sha256（一并更新 CLI 用，可选）
    pub cli_new_sha256: Option<String>,
    pub cli_new_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Copy { old_offset: u64, len: u64 },
    Insert(Vec<u8>),
}

fn encode_ops(ops: &[Op]) -> Vec<u8> {
    // 指令流与字面量流分离：指令流（type + offset + len）高度规律，单独压缩压缩率极高；字面量流纯数据块也更好压缩
    let mut meta = Vec::with_capacity(ops.len() * 20 + 8);
    let mut lits = Vec::new();
    let mut lit_len: u64 = 0;
    for op in ops {
        match op {
            Op::Copy { old_offset, len } => {
                meta.push(1u8);
                meta.extend_from_slice(&old_offset.to_le_bytes());
                meta.extend_from_slice(&len.to_le_bytes());
            }
            Op::Insert(bytes) => {
                meta.push(2u8);
                meta.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
                lits.extend_from_slice(bytes);
                lit_len += bytes.len() as u64;
            }
        }
    }
    let mut out = Vec::with_capacity(16 + meta.len() + lits.len());
    out.extend_from_slice(&(meta.len() as u64).to_le_bytes());
    out.extend_from_slice(&lit_len.to_le_bytes());
    out.extend_from_slice(&meta);
    out.extend_from_slice(&lits);
    out
}

fn decode_ops_stream(data: &[u8]) -> Result<Vec<Op>, String> {
    if data.len() < 16 {
        return Err("增量补丁流损坏：长度小于文件头".into());
    }
    let meta_len = u64::from_le_bytes(data[..8].try_into().unwrap()) as usize;
    let lit_len = u64::from_le_bytes(data[8..16].try_into().unwrap()) as usize;
    if meta_len.checked_add(lit_len).and_then(|sum| sum.checked_add(16)).map(|total| total <= data.len()).unwrap_or(false) == false {
        return Err("增量补丁流损坏：段长度声明越界".into());
    }
    let meta = &data[16..16 + meta_len];
    let lits = &data[16 + meta_len..16 + meta_len + lit_len];

    let mut ops = Vec::new();
    let mut mpos = 0usize;
    let mut lpos = 0usize;
    while mpos < meta.len() {
        let tag = meta[mpos];
        mpos += 1;
        match tag {
            1 => {
                if mpos + 16 > meta.len() {
                    return Err("增量补丁流损坏：Copy 指令截断".into());
                }
                let off = u64::from_le_bytes(meta[mpos..mpos + 8].try_into().unwrap());
                let len = u64::from_le_bytes(meta[mpos + 8..mpos + 16].try_into().unwrap());
                mpos += 16;
                if len > 512 * 1024 * 1024 {
                    return Err("增量补丁流包含异常超大 Copy 段，已拦截".into());
                }
                ops.push(Op::Copy { old_offset: off, len });
            }
            2 => {
                if mpos + 8 > meta.len() {
                    return Err("增量补丁流损坏：Insert 指令长度截断".into());
                }
                let len = u64::from_le_bytes(meta[mpos..mpos + 8].try_into().unwrap()) as usize;
                mpos += 8;
                if lpos + len > lits.len() {
                    return Err("增量补丁流损坏：字面量数据越界".into());
                }
                ops.push(Op::Insert(lits[lpos..lpos + len].to_vec()));
                lpos += len;
            }
            _ => return Err(format!("增量补丁流包含未知指令标签 0x{:02x}，已中止", tag)),
        }
    }
    Ok(ops)
}

fn push_copy(ops: &mut Vec<Op>, off: usize, len: usize) {
    if len == 0 { return; }
    if let Some(Op::Copy { old_offset, len: prev_len }) = ops.last_mut() {
        if *old_offset + *prev_len == off as u64 {
            *prev_len += len as u64;
            return;
        }
    }
    ops.push(Op::Copy { old_offset: off as u64, len: len as u64 });
}

fn push_insert(ops: &mut Vec<Op>, slice: &[u8]) {
    if slice.is_empty() { return; }
    if let Some(Op::Insert(prev)) = ops.last_mut() {
        prev.extend_from_slice(slice);
        return;
    }
    ops.push(Op::Insert(slice.to_vec()));
}

/// 基于 16 字节网格对齐采样的锚点匹配 + 前后字节级扩展差分算法：
/// 对任意位置的字节插入/删除错位免疫，Rust 机器码重排后也能稳定匹配大部分字节块。
fn hash_window(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &byte in b {
        h ^= byte as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn diff_ops(old: &[u8], new: &[u8]) -> Vec<Op> {
    if old.is_empty() {
        return if new.is_empty() { Vec::new() } else { vec![Op::Insert(new.to_vec())] };
    }
    if new.is_empty() {
        return Vec::new();
    }

    const STRIDE: usize = 8;        // 旧文件每 8 字节建一个锚点
    const ANCHOR_LEN: usize = 16;   // 锚点窗口 16 字节
    const MIN_MATCH: usize = 64;    // 连续匹配 >=64 字节才输出 Copy

    // HashMap 存锚点哈希 -> 候选偏移列表（最多记录 4 个不同偏移防退化）
    let mut index: HashMap<u64, Vec<u32>> = HashMap::with_capacity(old.len() / STRIDE + 1024);
    let max_off = if old.len() >= ANCHOR_LEN { old.len() - ANCHOR_LEN } else { 0 };
    let mut off = 0usize;
    while off <= max_off {
        let h = hash_window(&old[off..off + ANCHOR_LEN]);
        let v = index.entry(h).or_default();
        if v.len() < 4 {
            v.push(off as u32);
        }
        off += STRIDE;
    }

    let mut ops: Vec<Op> = Vec::new();
    let mut pos = 0usize;

    while pos + ANCHOR_LEN <= new.len() {
        let mut best_len = 0usize;
        let mut best_old_off = 0usize;
        let mut best_new_start = pos;

        // 扫描 pos..pos+STRIDE 范围内全部 8 个位置，保证与 old 的 8 字节网格有对齐交点
        'outer: for d in 0..STRIDE {
            let np = pos + d;
            if np + ANCHOR_LEN > new.len() {
                break;
            }
            let h = hash_window(&new[np..np + ANCHOR_LEN]);
            if let Some(cands) = index.get(&h) {
                for &c_off_u32 in cands {
                    let cand_off = c_off_u32 as usize;
                    if cand_off + ANCHOR_LEN > old.len() {
                        continue;
                    }
                    if old[cand_off..cand_off + ANCHOR_LEN] != new[np..np + ANCHOR_LEN] {
                        continue;
                    }
                    // 向后字节级扩展
                    let max_fwd = (new.len() - np).min(old.len() - cand_off);
                    let mut fwd = ANCHOR_LEN;
                    while fwd < max_fwd && new[np + fwd] == old[cand_off + fwd] {
                        fwd += 1;
                    }
                    // 向前扩展（不能越过已编码位置 pos）
                    let max_back = (np - pos).min(cand_off);
                    let mut back = 0usize;
                    while back < max_back && new[np - back - 1] == old[cand_off - back - 1] {
                        back += 1;
                    }

                    let total_len = back + fwd;
                    if total_len >= MIN_MATCH && total_len > best_len {
                        best_len = total_len;
                        best_new_start = np - back;
                        best_old_off = cand_off - back;
                        if best_len >= BLOCK_SIZE * 32 {
                            break 'outer;
                        }
                    }
                }
            }
        }

        if best_len >= MIN_MATCH {
            // 若匹配起点 best_new_start 在 pos 之后（d > 0 且 back 为 0 的情形），必须先把中间跳过的前导字节原样写入 Insert！
            if best_new_start > pos {
                push_insert(&mut ops, &new[pos..best_new_start]);
            }
            push_copy(&mut ops, best_old_off, best_len);
            pos = best_new_start + best_len;
        } else {
            push_insert(&mut ops, &new[pos..pos + 16.min(new.len() - pos)]);
            pos += 16.min(new.len() - pos);
        }
    }

    if pos < new.len() {
        push_insert(&mut ops, &new[pos..]);
    }

    ops
}

pub(crate) fn apply_ops(old: &[u8], ops: &[Op]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for op in ops {
        match op {
            Op::Copy { old_offset, len } => {
                let off = *old_offset as usize;
                let l = *len as usize;
                if off.checked_add(l).map(|end| end <= old.len()).unwrap_or(false) == false {
                    return Err(format!("补丁越界：尝试从本地旧二进制偏移 {} 读取 {} 字节（文件总大小 {}）——当前本地二进制版本或签名与增量包基线不一致", off, l, old.len()));
                }
                out.extend_from_slice(&old[off..off + l]);
            }
            Op::Insert(bytes) => {
                out.extend_from_slice(bytes);
            }
        }
    }
    Ok(out)
}

fn gzip_compress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("/usr/bin/gzip")
        .arg("-9")
        .arg("-c")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动系统 gzip 失败: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let owned = data.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&owned);
        drop(stdin);
    });
    let output = child.wait_with_output().map_err(|e| format!("等待 gzip 压缩失败: {e}"))?;
    let _ = writer.join();
    if !output.status.success() {
        return Err("gzip 压缩增量包失败".into());
    }
    Ok(output.stdout)
}

fn gzip_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("/usr/bin/gunzip")
        .arg("-c")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动系统 gunzip 失败: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let owned = data.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&owned);
        drop(stdin);
    });
    let output = child.wait_with_output().map_err(|e| format!("等待 gunzip 解压失败: {e}"))?;
    let _ = writer.join();
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("增量包解压失败（文件可能损坏或不完整）：{}", err.trim()));
    }
    Ok(output.stdout)
}

/// 生成增量升级补丁包（同时可包含 CLI 二进制差分，实现 GUI + CLI 一体化增量升级）
pub fn create_delta_package(
    old_gui: &[u8],
    new_gui: &[u8],
    old_cli: Option<&[u8]>,
    new_cli: Option<&[u8]>,
    from_version: &str,
    to_version: &str,
) -> Result<Vec<u8>, String> {
    let ops = diff_ops(old_gui, new_gui);
    let gui_enc = encode_ops(&ops);
    let gui_part_len = gui_enc.len() as u64;
    let mut stream = gui_enc;

    let mut cli_new_sha = None;
    let mut cli_new_size = 0u64;
    if let (Some(nc), Some(oc)) = (new_cli, old_cli) {
        cli_new_sha = Some(sha256_hex(nc));
        cli_new_size = nc.len() as u64;
        let cli_enc = encode_ops(&diff_ops(oc, nc));
        // CLI 编码长度记录在 header 后段？直接在 CLI 段前写 8 字节长度！
        stream.extend_from_slice(&(cli_enc.len() as u64).to_le_bytes());
        stream.extend_from_slice(&cli_enc);
    } else if let Some(nc) = new_cli {
        // 无旧 CLI 基线：写入 cli_enc.len() = u64::MAX 哨兵表示内嵌完整 CLI 字节
        cli_new_sha = Some(sha256_hex(nc));
        cli_new_size = nc.len() as u64;
        stream.extend_from_slice(&u64::MAX.to_le_bytes());
        stream.extend_from_slice(nc);
    }

    let compressed = gzip_compress(&stream)?;
    let header = DeltaHeader {
        format_version: 1,
        from_version: from_version.to_string(),
        to_version: to_version.to_string(),
        old_sha256: sha256_hex(old_gui),
        new_sha256: sha256_hex(new_gui),
        old_size: old_gui.len() as u64,
        new_size: new_gui.len() as u64,
        gui_part_len,
        cli_new_sha256: cli_new_sha,
        cli_new_size,
    };
    let hjson = serde_json::to_vec(&header).map_err(|e| format!("序列化增量包头失败: {e}"))?;
    let mut out = Vec::with_capacity(8 + 4 + hjson.len() + compressed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(hjson.len() as u32).to_le_bytes());
    out.extend_from_slice(&hjson);
    out.extend_from_slice(&compressed);
    Ok(out)
}

pub fn parse_delta_header(package_bytes: &[u8]) -> Result<(DeltaHeader, &[u8]), String> {
    if package_bytes.len() < 12 || &package_bytes[..8] != MAGIC {
        return Err("这不是澄净的有效增量补丁包（文件头魔数不匹配或文件为空）".into());
    }
    let hlen = u32::from_le_bytes(package_bytes[8..12].try_into().unwrap()) as usize;
    if hlen == 0 || hlen > 65536 || 12 + hlen > package_bytes.len() {
        return Err("增量补丁包头长度异常（文件损坏）".into());
    }
    let header: DeltaHeader = serde_json::from_slice(&package_bytes[12..12 + hlen])
        .map_err(|e| format!("解析增量包元数据失败: {e}"))?;
    if header.format_version != 1 {
        return Err(format!("不支持的增量包格式版本 {}（当前工具仅支持 1）", header.format_version));
    }
    Ok((header, &package_bytes[12 + hlen..]))
}

/// 在内存中基于给定的本地旧二进制字节打补丁，并严格校验新二进制 SHA-256。
/// 若本地旧二进制与官方基线不完全一致：只要最终生成的新二进制 SHA-256 与官方发布值一致，同样视为合法（内容等价）！
pub fn apply_delta_in_memory(
    package_bytes: &[u8],
    local_old_gui: &[u8],
    local_old_cli: Option<&[u8]>,
) -> Result<(DeltaHeader, Vec<u8>, Option<Vec<u8>>), String> {
    let (header, payload) = parse_delta_header(package_bytes)?;
    let mut new_cli_bytes: Option<Vec<u8>> = None;

    if local_old_gui.len() as u64 != header.old_size {
        return Err(format!(
            "增量包适用于从 {} 版本升级，但当前本地主程序大小与 {} 版本官方二进制不符。\n请确认当前运行的是 v{} 版本（在「设置」页可查看版本号）。",
            header.from_version, header.from_version, header.from_version
        ));
    }

    let stream = gzip_decompress(payload)?;

    if header.gui_part_len > stream.len() as u64 {
        return Err("增量包内 GUI 段长度越界（数据损坏）".into());
    }
    let g_len = header.gui_part_len as usize;
    let gui_part: Vec<u8> = stream[..g_len].to_vec();
    let cli_section = &stream[g_len..];

    let ops = decode_ops_stream(&gui_part)?;
    let new_gui = apply_ops(local_old_gui, &ops)?;
    if new_gui.len() as u64 != header.new_size {
        return Err(format!("补丁生成文件大小（{}）与预期（{}）不一致，已拒绝安装", new_gui.len(), header.new_size));
    }
    let got_sha = sha256_hex(&new_gui);
    if got_sha != header.new_sha256 {
        return Err("补丁完整性校验未通过（生成二进制 SHA-256 与官方发布值不一致）。这通常发生在本地主程序曾被修改或非同源构建。为保护软件，已拒绝写入且未改动任何原文件。".into());
    }

    // CLI 处理：紧跟在 GUI 编码段后 8 字节长度前缀
    if !cli_section.is_empty() {
        if cli_section.len() < 8 {
            return Err("增量包 CLI 段长度不足".into());
        }
        let c_len = u64::from_le_bytes(cli_section[..8].try_into().unwrap());
        if c_len == u64::MAX {
            // 内嵌完整 CLI 字节
            let raw = &cli_section[8..];
            if let Some(exp_sha) = &header.cli_new_sha256 {
                if sha256_hex(raw) != *exp_sha {
                    return Err("增量包内嵌 CLI 字节 SHA-256 校验失败".into());
                }
                new_cli_bytes = Some(raw.to_vec());
            }
        } else {
            let cl = c_len as usize;
            if 8 + cl > cli_section.len() {
                return Err("增量包 CLI 段越界".into());
            }
            let c_ops = decode_ops_stream(&cli_section[8..8 + cl])?;
            if let (Some(oc), Some(exp_sha)) = (local_old_cli, &header.cli_new_sha256) {
                if let Ok(patched) = apply_ops(oc, &c_ops) {
                    if sha256_hex(&patched) == *exp_sha {
                        new_cli_bytes = Some(patched);
                    }
                }
            }
        }
    }

    Ok((header, new_gui, new_cli_bytes))
}

/// 更新 .app 的 Info.plist 中 CFBundleShortVersionString 与 CFBundleVersion（在统一 codesign 之前调用）
pub fn update_app_bundle_version_strings(app_root: &Path, version: &str) -> Result<(), String> {
    let plist = app_root.join("Contents/Info.plist");
    if !plist.is_file() {
        return Err(format!("找不到 App 的 Info.plist：{}", plist.display()));
    }
    for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
        let p = plist.to_string_lossy().to_string();
        let r = fsutil::run_process("/usr/bin/plutil", &["-replace", key, "-string", version, &p], 10);
        if !r.ok() {
            return Err(format!("更新 Info.plist {} 失败：{}", key, r.stderr.trim()));
        }
    }
    Ok(())
}

/// 在磁盘上对指定文件执行增量升级安装（原子写入临时文件 → SHA 校验 → 替换 inode → ad-hoc 重签并验证 → 保留 .prev 旧版备份）
pub fn apply_delta_to_files(
    package_bytes: &[u8],
    gui_target: &Path,
    cli_target: Option<&Path>,
) -> Result<DeltaHeader, String> {
    let local_old_gui = std::fs::read(gui_target)
        .map_err(|e| format!("无法读取当前主程序文件 {}：{e}", gui_target.display()))?;
    let local_old_cli: Option<Vec<u8>> = cli_target.and_then(|cp| std::fs::read(cp).ok());

    // 1. 全部内存运算与 SHA-256 校验通过后才碰磁盘原文件！
    let (header, new_gui, final_cli) = apply_delta_in_memory(
        package_bytes,
        &local_old_gui,
        local_old_cli.as_deref(),
    )?;

    // 2. 写入同目录临时文件
    let parent = gui_target.parent().ok_or("主程序路径无父目录")?;
    let tmp_gui = parent.join(format!(".fxClear.dlt-tmp-{}", std::process::id()));
    std::fs::write(&tmp_gui, &new_gui).map_err(|e| {
        format!("写入新二进制临时文件失败（可能没有写入权限 {}）：{e}", parent.display())
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_gui, std::fs::Permissions::from_mode(0o755));
    }

    let disk_sha = sha256_file_hex(&tmp_gui)?;
    if disk_sha != header.new_sha256 {
        let _ = std::fs::remove_file(&tmp_gui);
        return Err("写入磁盘后的新二进制校验不一致，已自动删除临时文件，原文件未受影响".into());
    }

    // 3. 备份旧二进制到 App 包外（不污染 App 包内签名封印资源清单），并原子替换 inode
    let app_root_for_bak = locate_app_root(gui_target);
    let prev_bak = if app_root_for_bak.is_some() {
        let bdir = crate::safety::home_dir().join("Library/Application Support/fxClear/Backups");
        let _ = std::fs::create_dir_all(&bdir);
        bdir.join(format!("fxClear-{}.prev", header.from_version))
    } else {
        parent.join("fxClear.prev")
    };
    let _ = std::fs::copy(gui_target, &prev_bak);
    std::fs::rename(&tmp_gui, gui_target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_gui);
        format!("原子替换主程序文件失败：{e}")
    })?;

    // 3b. 同步更新 .app/Contents/Info.plist 的版本号（否则升级器下次读 Info.plist 还会误判旧版本重复升级！）
    if let Some(ref ar) = app_root_for_bak {
        update_app_bundle_version_strings(ar, &header.to_version)?;
    }

    // 4. 原子替换 CLI（必须在 codesign 之前完成所有文件替换）：App 包内 Resources/fxclear 与外部 cli_target 一并更新
    if let Some(ref cli_bytes) = final_cli {
        let mut targets: Vec<PathBuf> = Vec::new();
        if let Some(cp) = cli_target {
            targets.push(cp.to_path_buf());
        }
        // 若主程序在 .app/Contents/MacOS/fxClear，同步更新 App 内 Resources/fxclear（避免 App 内外 CLI 版本不一致）
        if let Some(app_root) = locate_app_root(gui_target) {
            targets.push(app_root.join("Contents/Resources/fxclear"));
        }
        for cp in targets {
            if let Some(cdir) = cp.parent() {
                let _ = std::fs::create_dir_all(cdir);
                let tmp_c = cdir.join(format!(".fxclear.dlt-tmp-{}-{}", std::process::id(), cp.components().count()));
                if std::fs::write(&tmp_c, cli_bytes).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(&tmp_c, std::fs::Permissions::from_mode(0o755));
                    }
                    let _ = std::fs::rename(&tmp_c, &cp);
                }
            }
        }
    }

    // 5. 全部文件替换完毕后，统一对整个 .app 执行一次 ad-hoc 重签并严格验证签名
    if let Some(app_root) = locate_app_root(gui_target) {
        let cs_res = fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &app_root.to_string_lossy()], 60);
        if cs_res.ok() {
            let verify = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &app_root.to_string_lossy()], 30);
            if !verify.ok() {
                return Err(format!("升级后应用签名验证失败（可恢复 fxClear.prev 回滚）：{}", verify.stderr.trim()));
            }
        } else {
            return Err(format!("对升级后的应用重新签名失败：{}", cs_res.stderr.trim()));
        }
    } else {
        let _ = fsutil::run_process("/usr/bin/codesign", &["--force", "--sign", "-", &gui_target.to_string_lossy()], 30);
    }

    Ok(header)
}

fn locate_app_root(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    let app = contents.parent()?;
    if app.extension().map(|s| s == "app").unwrap_or(false) {
        Some(app.to_path_buf())
    } else {
        None
    }
}

/// 找到当前正在运行的 GUI 可执行文件对应的 CLI 安装位置（优先 ~/.local/bin/fxclear）
pub fn default_cli_install_path() -> PathBuf {
    crate::safety::home_dir().join(".local/bin/fxclear")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_standard_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn roundtrip_delta_on_random_and_structured_binaries() {
        // 生成 2MB 伪随机+重复块混合数据模拟真实机器码二进制
        let mut old = Vec::with_capacity(2 * 1024 * 1024);
        let mut seed: u64 = 42;
        for i in 0..(2 * 1024 * 1024) {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            // 每 1024 字节有规律结构，混入周期
            let _ = i;
            let v = ((seed >> 32) as u8) ^ ((seed >> 17) as u8);
            old.push(v);
        }

        // 修改少量位置 + 中间插入一段 + 末尾追加，模拟版本改动
        let mut new = old.clone();
        for i in 100_000..100_500 { new[i] ^= 0xFF; }
        new.splice(500_000..500_000, b"NEW INSERTED CHUNK WITH SIGNIFICANT TEXT AND CODE BYTES".iter().copied());
        for i in 900_000..902_000 { new[i] = ((i * 17) % 251) as u8; }
        new.extend_from_slice(b"TRAILER APPENDED AT END OF NEW BINARY");

        let pkg = create_delta_package(&old, &new, None, None, "0.4.3", "0.4.4").expect("create delta");
        println!("old={} new={} delta_package={} bytes", old.len(), new.len(), pkg.len());
        assert!(pkg.len() < 1024 * 1024, "增量包应该远小于原文件（1KB 改动应只有几十 KB）！实际 {} 字节", pkg.len());

        // 1) 本地旧文件与官方完全一致 → 正常打补丁
        let (h, patched, _) = apply_delta_in_memory(&pkg, &old, None).unwrap();
        assert_eq!(h.to_version, "0.4.4");
        assert_eq!(patched, new, "打补丁后的字节必须与目标新文件 100% 相等！");

        // 2) 本地旧文件被篡改（字节损坏）→ 必须被 SHA 校验拦截且报错，绝不返回错误文件
        let mut tampered = old.clone();
        tampered[42_000] ^= 0x01; // 改一个恰好位于被 Copy 块里的字节
        let res = apply_delta_in_memory(&pkg, &tampered, None);
        assert!(res.is_err(), "基线文件字节不一致导致结果哈希错误时，SHA 校验必须拦截！");
    }

    #[test]
    fn corrupted_or_wrong_magic_packages_are_rejected() {
        assert!(parse_delta_header(b"not a package").is_err());
        assert!(parse_delta_header(b"").is_err());
    }



    #[test]
    fn real_binary_delta_roundtrip_on_21mb_binary_if_present() {
        let candidate = Path::new("target/release/fxapp");
        let alt = Path::new("../../target/release/fxapp");
        let p = if candidate.is_file() { candidate } else { alt };
        if !p.is_file() {
            return; // CI 环境还没构建 release 二进制时跳过
        }
        let old_bin = std::fs::read(p).unwrap();
        let mut new_bin = old_bin.clone();
        // 在 3 个不连续的代码区域改动共 8KB 字节（模拟新版本少量代码变动）
        for region in [500_000usize, 5_000_000, 12_000_000] {
            if region + 8192 <= new_bin.len() {
                for b in &mut new_bin[region..region + 8192] {
                    *b ^= 0x5A;
                }
            }
        }
        let pkg = create_delta_package(&old_bin, &new_bin, None, None, "0.4.3", "0.4.4").unwrap();
        let ratio = pkg.len() as f64 / old_bin.len() as f64 * 100.0;
        println!("REAL 21MB binary delta: old={} bytes, delta_pkg={} bytes ({:.2}% of full binary)", old_bin.len(), pkg.len(), ratio);
        assert!(pkg.len() * 10 < old_bin.len(), "增量包应小于完整二进制的 10%，实际占 {:.2}%", ratio);
        let (_, rebuilt, _) = apply_delta_in_memory(&pkg, &old_bin, None).unwrap();
        assert_eq!(rebuilt, new_bin, "真实 21MB 二进制差分还原必须逐字节一致！");
    }

    #[test]
    fn fuzz_200_random_edits_always_reconstruct_exact_bytes() {
        let mut seed: u64 = 0x12345678;
        let mut next_u64 = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed
        };
        for round in 0..200 {
            // 构造 20KB~80KB 初始内容（混合半重复模式让 Copy 命中率高低都有）
            let len = 20_000 + (next_u64() % 60_000) as usize;
            let mut old = Vec::with_capacity(len);
            for _ in 0..len / 16 {
                let chunk = next_u64().to_le_bytes();
                old.extend_from_slice(&chunk);
                old.extend_from_slice(&chunk); // 重复一次模拟机器码重复块
            }

            let mut new = old.clone();
            let edits = 1 + (next_u64() % 25) as usize;
            for _ in 0..edits {
                let kind = next_u64() % 4;
                let pos = (next_u64() as usize) % (new.len().max(1) + 1);
                match kind {
                    0 => {
                        // 插入随机长度字节（1~500 字节，特别测 1~31 小碎块）
                        let n = 1 + (next_u64() % 500) as usize;
                        let buf: Vec<u8> = (0..n).map(|_| (next_u64() & 0xFF) as u8).collect();
                        new.splice(pos.min(new.len())..pos.min(new.len()), buf);
                    }
                    1 if !new.is_empty() => {
                        // 删除随机长度字节
                        let end = (pos + (next_u64() % 300) as usize).min(new.len());
                        new.drain(pos.min(new.len())..end);
                    }
                    2 if !new.is_empty() => {
                        // 翻转单个字节
                        let p = pos.min(new.len() - 1);
                        new[p] ^= (next_u64() & 0xFF) as u8;
                    }
                    _ => {
                        // 把文件开头的一段复制粘贴到随机位置（模拟代码块移动）
                        let n = 100.min(new.len()).min(2000);
                        if n > 0 {
                            let snippet: Vec<u8> = new[..n].to_vec();
                            let dst = pos.min(new.len());
                            new.splice(dst..dst, snippet);
                        }
                    }
                }
            }

            let ops = diff_ops(&old, &new);
            let encoded = encode_ops(&ops);
            let decoded = decode_ops_stream(&encoded).unwrap();
            let rebuilt = apply_ops(&old, &decoded).expect("apply_ops");
            assert_eq!(rebuilt, new, "第 {} 轮随机模糊测试重建字节不一致（old={} new={} rebuilt={}）", round, old.len(), new.len(), rebuilt.len());
        }
    }

    #[test]
    fn full_cli_inclusion_also_roundtrips() {
        let old = vec![b'A'; 100_000];
        let mut new = old.clone();
        new.extend_from_slice(&[1, 2, 3, 4, 5]);
        let cli_old = b"old cli bytes content example";
        let cli_new = b"new cli bytes content example v2";
        // 下面分别测试内嵌模式与差分模式
        // old_cli 非 None 时生成的是 CLI 差分，无旧 CLI 传入则 CLI 差分跳过；另外再测无旧 CLI 传入走内嵌的情况
        let pkg_full = create_delta_package(&old, &new, None, Some(cli_new), "0.4.3", "0.4.4").unwrap();
        let (_, _, cli_out) = apply_delta_in_memory(&pkg_full, &old, None).unwrap();
        assert_eq!(cli_out.unwrap(), cli_new, "无旧 CLI 基线内嵌模式应能直接提取 CLI");

        // 差分模式传入匹配的旧 CLI 也必须完整还原差分后的新 CLI！
        let pkg_diff = create_delta_package(&old, &new, Some(cli_old), Some(cli_new), "0.4.3", "0.4.4").unwrap();
        let (h, _, cli_out2) = apply_delta_in_memory(&pkg_diff, &old, Some(cli_old)).unwrap();
        assert_eq!(cli_out2.unwrap(), cli_new, "传入相同旧 CLI 基线时必须成功还原差分后的 CLI！");
        let _ = h;
        assert_eq!(h.cli_new_size, cli_new.len() as u64);
    }
}

#[cfg(test)]
mod info_plist_update_tests {
    use super::*;

    #[test]
    fn update_app_bundle_version_strings_writes_both_keys() {
        let dir = std::env::temp_dir().join(format!("fxc_plist_test_{}", std::process::id()));
        let contents = dir.join("Test.app/Contents");
        std::fs::create_dir_all(&contents).unwrap();
        let plist = contents.join("Info.plist");
        std::fs::write(&plist, r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleShortVersionString</key>
    <string>0.4.4</string>
    <key>CFBundleVersion</key>
    <string>0.4.4</string>
</dict>
</plist>
"#).unwrap();
        update_app_bundle_version_strings(&dir.join("Test.app"), "0.5.0").unwrap();
        let r1 = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleShortVersionString", "raw", &plist.to_string_lossy()], 5);
        let r2 = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleVersion", "raw", &plist.to_string_lossy()], 5);
        assert_eq!(r1.stdout.trim(), "0.5.0");
        assert_eq!(r2.stdout.trim(), "0.5.0");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
