//! Pure-Rust phoneme RAG hotword corrector (`hot.txt`) and regex rule engine (`hot-rule.txt`).
//! 100% compatible with CapsWriter-Offline's `target | alias1 | alias2 ~~~ blacklist1 | blacklist2`
//! syntax, boundary-constrained fuzzy phoneme edit distance, and auto hot-reload.

use pinyin::ToPinyin;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Zh,
    En,
    Num,
    Other,
}

#[derive(Debug, Clone)]
struct Phoneme {
    val: String,
    lang: Lang,
    is_word_start: bool,
    is_word_end: bool,
    is_tone: bool,
    byte_start: usize,
    byte_end: usize,
}

const ZH_INITIALS: &[&str] = &[
    "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "r",
    "z", "c", "s", "y", "w",
];

fn is_similar_zh_phoneme(a: &str, b: &str) -> bool {
    const PAIRS: &[(&str, &str)] = &[
        ("an", "ang"),
        ("en", "eng"),
        ("in", "ing"),
        ("ian", "iang"),
        ("uan", "uang"),
        ("z", "zh"),
        ("c", "ch"),
        ("s", "sh"),
        ("l", "n"),
        ("f", "h"),
        ("ai", "ei"),
        ("o", "uo"),
        ("e", "ie"),
        ("p", "t"),
        ("p", "b"),
        ("t", "d"),
        ("k", "g"),
    ];
    PAIRS
        .iter()
        .any(|&(x, y)| (a == x && b == y) || (a == y && b == x))
}

fn split_pinyin_syllable(syllable_with_tone: &str) -> (Option<String>, String, String) {
    let tone = syllable_with_tone
        .chars()
        .last()
        .filter(|c| c.is_ascii_digit())
        .map(|c| c.to_string())
        .unwrap_or_else(|| "5".to_string());
    let plain = syllable_with_tone.trim_end_matches(|c: char| c.is_ascii_digit());

    for &init in ZH_INITIALS {
        if let Some(fin) = plain.strip_prefix(init) {
            if !fin.is_empty() {
                return (Some(init.to_string()), fin.to_string(), tone);
            }
        }
    }
    (None, plain.to_string(), tone)
}

fn text_to_phonemes(text: &str) -> Vec<Phoneme> {
    let mut seq = Vec::new();
    let bytes = text.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let ch = text[pos..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            if let Some(py) = ch.to_pinyin() {
                let (init, fin, tone) = split_pinyin_syllable(py.with_tone_num_end());
                let has_init = init.is_some();
                if let Some(i) = init {
                    seq.push(Phoneme {
                        val: i,
                        lang: Lang::Zh,
                        is_word_start: true,
                        is_word_end: false,
                        is_tone: false,
                        byte_start: pos,
                        byte_end: pos + ch_len,
                    });
                }
                if !fin.is_empty() {
                    seq.push(Phoneme {
                        val: fin,
                        lang: Lang::Zh,
                        is_word_start: !has_init,
                        is_word_end: false,
                        is_tone: false,
                        byte_start: pos,
                        byte_end: pos + ch_len,
                    });
                }
                seq.push(Phoneme {
                    val: tone,
                    lang: Lang::Zh,
                    is_word_start: false,
                    is_word_end: true,
                    is_tone: true,
                    byte_start: pos,
                    byte_end: pos + ch_len,
                });
            } else {
                seq.push(Phoneme {
                    val: ch.to_string(),
                    lang: Lang::Zh,
                    is_word_start: true,
                    is_word_end: true,
                    is_tone: false,
                    byte_start: pos,
                    byte_end: pos + ch_len,
                });
            }
            pos += ch_len;
        } else if ch.is_ascii_alphanumeric() {
            // Split camelCase / letter-digit boundaries just like CapsWriter's algo_phoneme.py
            let start = pos;
            let mut end = pos + ch_len;
            let mut prev = ch;
            while end < bytes.len() {
                let cur = text[end..].chars().next().unwrap();
                if !cur.is_ascii_alphanumeric() {
                    break;
                }
                if (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
                    || (prev.is_ascii_alphabetic() && cur.is_ascii_digit())
                    || (prev.is_ascii_digit() && cur.is_ascii_alphabetic())
                {
                    break;
                }
                prev = cur;
                end += cur.len_utf8();
            }
            let token = &text[start..end];
            let lang = if token.bytes().all(|b| b.is_ascii_digit()) {
                Lang::Num
            } else {
                Lang::En
            };
            let tlen = token.len();
            for (i, b) in token.bytes().enumerate() {
                let low = (b as char).to_ascii_lowercase().to_string();
                seq.push(Phoneme {
                    val: low,
                    lang,
                    is_word_start: i == 0,
                    is_word_end: i + 1 == tlen,
                    is_tone: false,
                    byte_start: start + i,
                    byte_end: start + i + 1,
                });
            }
            pos = end;
        } else {
            if ch.is_alphabetic() {
                seq.push(Phoneme {
                    val: ch.to_lowercase().to_string(),
                    lang: Lang::Other,
                    is_word_start: true,
                    is_word_end: true,
                    is_tone: false,
                    byte_start: pos,
                    byte_end: pos + ch_len,
                });
            }
            pos += ch_len;
        }
    }
    seq
}

fn phoneme_cost(h: &Phoneme, inp: &Phoneme) -> f32 {
    if h.lang != inp.lang {
        return 1.0;
    }
    if h.val == inp.val {
        return 0.0;
    }
    if h.lang == Lang::Zh {
        if h.is_tone && inp.is_tone {
            return 0.5;
        }
        if is_similar_zh_phoneme(&h.val, &inp.val) {
            return 0.5;
        }
    }
    1.0
}

fn fuzzy_substring_search(hw: &[Phoneme], input: &[Phoneme], threshold: f32) -> Vec<(f32, usize, usize)> {
    let n = hw.len();
    let m = input.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }

    let mut dp = vec![vec![f32::INFINITY; m + 1]; n + 1];
    let mut start_pos = vec![vec![0usize; m + 1]; n + 1];

    for j in 0..=m {
        if j == 0 || (j < m && input[j].is_word_start) {
            dp[0][j] = 0.0;
            start_pos[0][j] = j;
        }
    }

    let max_allowed_dist = n as f32 * (1.0 - threshold) + 2.0;

    for i in 1..=n {
        let h = &hw[i - 1];
        let mut row_min = f32::INFINITY;
        for j in 1..=m {
            let cost = phoneme_cost(h, &input[j - 1]);
            let d_match = dp[i - 1][j - 1] + cost;
            let d_del = dp[i - 1][j] + 1.0;
            let d_ins = dp[i][j - 1] + 1.0;

            if d_match <= d_del && d_match <= d_ins {
                dp[i][j] = d_match;
                start_pos[i][j] = start_pos[i - 1][j - 1];
            } else if d_del <= d_ins {
                dp[i][j] = d_del;
                start_pos[i][j] = start_pos[i - 1][j];
            } else {
                dp[i][j] = d_ins;
                start_pos[i][j] = start_pos[i][j - 1];
            }
            if dp[i][j] < row_min {
                row_min = dp[i][j];
            }
        }
        if row_min > max_allowed_dist {
            return Vec::new();
        }
    }

    let mut by_end: HashMap<usize, (f32, usize, usize)> = HashMap::new();
    for j in 1..=m {
        if !input[j - 1].is_word_end {
            continue;
        }
        let dist = dp[n][j];
        if dist >= n as f32 * 0.8 {
            continue;
        }
        let score = 1.0 - (dist / n as f32);
        if score >= threshold {
            let s = start_pos[n][j];
            if s < j {
                match by_end.get(&j) {
                    Some(&(prev_s, _, _)) if prev_s >= score => {}
                    _ => {
                        by_end.insert(j, (score, s, j));
                    }
                }
            }
        }
    }

    let mut res: Vec<(f32, usize, usize)> = by_end.into_values().collect();
    res.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    res
}

struct HotwordEntry {
    target: String,
    variants: Vec<Vec<Phoneme>>,
    blacklist: Vec<String>,
}

struct MatchSpan {
    byte_start: usize,
    byte_end: usize,
    score: f32,
    entry_idx: usize,
}

pub struct HotwordEngine {
    entries: Vec<HotwordEntry>,
    /// Fast inverted index from non-tone phoneme value -> list of entry indices
    index: HashMap<String, Vec<usize>>,
    rules: Vec<(Regex, String)>,
    threshold: f32,
    hot_path: Option<PathBuf>,
    rule_path: Option<PathBuf>,
    hot_mtime: Option<SystemTime>,
    rule_mtime: Option<SystemTime>,
}

impl HotwordEngine {
    pub fn new(threshold: f32) -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
            rules: Vec::new(),
            threshold,
            hot_path: None,
            rule_path: None,
            hot_mtime: None,
            rule_mtime: None,
        }
    }

    pub fn bind_files(&mut self, hot_path: PathBuf, rule_path: PathBuf) {
        self.hot_path = Some(hot_path);
        self.rule_path = Some(rule_path);
        self.hot_mtime = None;
        self.rule_mtime = None;
        self.reload_if_changed();
    }

    pub fn set_threshold(&mut self, thresh: f32) {
        self.threshold = thresh.clamp(0.5, 0.99);
    }

    pub fn reload_if_changed(&mut self) {
        if let Some(ref p) = self.hot_path.clone() {
            let mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
            if mtime != self.hot_mtime {
                self.hot_mtime = mtime;
                if let Ok(content) = fs::read_to_string(p) {
                    self.load_hotwords_str(&content);
                } else {
                    self.entries.clear();
                    self.index.clear();
                }
            }
        }
        if let Some(ref p) = self.rule_path.clone() {
            let mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
            if mtime != self.rule_mtime {
                self.rule_mtime = mtime;
                if let Ok(content) = fs::read_to_string(p) {
                    self.load_rules_str(&content);
                } else {
                    self.rules.clear();
                }
            }
        }
    }

    pub fn load_hotwords_str(&mut self, content: &str) -> usize {
        self.entries.clear();
        self.index.clear();

        for raw in content.trim_start_matches('\u{feff}').lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (hw_part, bl_part) = match line.split_once("~~~") {
                Some((a, b)) => (a, b),
                None => (line, ""),
            };
            let parts: Vec<&str> = hw_part
                .split('|')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                continue;
            }
            let target = parts[0].to_string();
            let mut variants = Vec::new();
            let mut key_tokens = HashSet::new();
            for p in &parts {
                let ph = text_to_phonemes(p);
                if !ph.is_empty() {
                    for tok in &ph {
                        if !tok.is_tone {
                            key_tokens.insert(tok.val.clone());
                        }
                    }
                    variants.push(ph);
                }
            }
            if variants.is_empty() {
                continue;
            }
            let blacklist: Vec<String> = bl_part
                .split('|')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();

            let idx = self.entries.len();
            self.entries.push(HotwordEntry {
                target,
                variants,
                blacklist,
            });
            for k in key_tokens {
                self.index.entry(k).or_default().push(idx);
            }
        }
        self.entries.len()
    }

    pub fn load_rules_str(&mut self, content: &str) -> usize {
        self.rules.clear();
        for raw in content.trim_start_matches('\u{feff}').lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((pat, repl)) = line.split_once(" = ") {
                let pat = pat.trim();
                if pat.is_empty() {
                    continue;
                }
                // Convert Python `\1`, `\2` backreferences to Rust `${1}`, `${2}` and `\s` to space
                let repl_rust = convert_replacement_syntax(repl.trim());
                if let Ok(re) = Regex::new(pat) {
                    self.rules.push((re, repl_rust));
                }
            }
        }
        self.rules.len()
    }

    pub fn apply(&self, text: &str, enable_hotwords: bool, enable_rules: bool) -> String {
        let mut out = if enable_hotwords {
            self.apply_hotwords(text)
        } else {
            text.to_string()
        };
        if enable_rules {
            out = self.apply_rules(&out);
        }
        out
    }

    fn apply_hotwords(&self, text: &str) -> String {
        if text.is_empty() || self.entries.is_empty() {
            return text.to_string();
        }
        let input_ph = text_to_phonemes(text);
        if input_ph.is_empty() {
            return text.to_string();
        }

        // 1. Coarse filter via inverted index
        let mut candidate_hits: HashMap<usize, usize> = HashMap::new();
        for p in &input_ph {
            if p.is_tone {
                continue;
            }
            if let Some(list) = self.index.get(&p.val) {
                for &idx in list {
                    *candidate_hits.entry(idx).or_insert(0) += 1;
                }
            }
        }

        // 2. Fine boundary-constrained DP search on candidates
        let mut matches: Vec<MatchSpan> = Vec::new();
        for (entry_idx, hit_count) in candidate_hits {
            let entry = &self.entries[entry_idx];
            // Minimum shared non-tone phonemes required to possibly reach threshold
            let min_var_len = entry
                .variants
                .iter()
                .map(|v| v.iter().filter(|p| !p.is_tone).count())
                .min()
                .unwrap_or(1);
            if (hit_count as f32) < (min_var_len as f32 * 0.45).floor().max(1.0) {
                continue;
            }
            for variant in &entry.variants {
                for (score, s_idx, e_idx) in fuzzy_substring_search(variant, &input_ph, self.threshold) {
                    let b_start = input_ph[s_idx].byte_start;
                    let b_end = input_ph[e_idx - 1].byte_end;
                    matches.push(MatchSpan {
                        byte_start: b_start,
                        byte_end: b_end,
                        score,
                        entry_idx,
                    });
                }
            }
        }

        if matches.is_empty() {
            return text.to_string();
        }

        // 3. Conflict resolution: highest score, then longest span
        matches.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| (b.byte_end - b.byte_start).cmp(&(a.byte_end - a.byte_start)))
        });

        let mut chosen: Vec<MatchSpan> = Vec::new();
        let mut occupied: Vec<(usize, usize)> = Vec::new();

        for m in matches {
            let entry = &self.entries[m.entry_idx];
            if is_blacklisted(text, m.byte_start, m.byte_end, &entry.blacklist) {
                continue;
            }
            if occupied
                .iter()
                .any(|&(s, e)| !(m.byte_end <= s || m.byte_start >= e))
            {
                continue;
            }
            occupied.push((m.byte_start, m.byte_end));
            if &text[m.byte_start..m.byte_end] != entry.target {
                chosen.push(m);
            }
        }

        if chosen.is_empty() {
            return text.to_string();
        }

        // 4. Replace from right to left
        chosen.sort_by(|a, b| b.byte_start.cmp(&a.byte_start));
        let mut out = text.to_string();
        for m in chosen {
            out.replace_range(m.byte_start..m.byte_end, &self.entries[m.entry_idx].target);
        }
        out
    }

    fn apply_rules(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (re, repl) in &self.rules {
            out = re.replace_all(&out, repl.as_str()).into_owned();
        }
        out
    }
}

fn is_blacklisted(text: &str, byte_start: usize, byte_end: usize, blacklist: &[String]) -> bool {
    if blacklist.is_empty() {
        return false;
    }
    // Expand +/- 6 characters around match span
    let left_chars: Vec<(usize, char)> = text[..byte_start].char_indices().collect();
    let win_start = if left_chars.len() > 6 {
        left_chars[left_chars.len() - 6].0
    } else {
        0
    };
    let right_chars: Vec<(usize, char)> = text[byte_end..].char_indices().collect();
    let win_end = if right_chars.len() > 6 {
        byte_end + right_chars[6].0
    } else {
        text.len()
    };
    let ctx = text[win_start..win_end].to_lowercase();
    blacklist.iter().any(|b| ctx.contains(b))
}

fn convert_replacement_syntax(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            match next {
                's' => {
                    out.push(' ');
                    i += 2;
                    continue;
                }
                'n' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                '1'..='9' => {
                    out.push_str(&format!("${{{next}}}"));
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Write a helpful starter `hot.txt` if none exists yet.
pub fn ensure_default_hot_files(hot_path: &Path, rule_path: &Path) {
    if !hot_path.exists() {
        let starter = "\
# 客户端音素热词文件（保存后自动生效）
# 格式：目标词 | 别名1 | 别名2 ~~~ 黑名单词1 | 黑名单词2
#
CapsWriter | Caps Rider
Claude | 克劳德 | 克劳得 | Cloud ~~~ Weather | Sky | 阿里云 | 腾讯云 | 云盘 | 天气
Gemini | 杰米尼 | 杰米奈
DeepSeek | Deep Seek | 迪普西克
Qwen | 千问 | Q wen
Cursor | Curosr | 卡瑟尔
Ollama | 欧拉玛 | 奥拉玛
PyTorch
Transformer
";
        let _ = fs::write(hot_path, starter);
    }
    if !rule_path.exists() {
        let starter_rules = "\
# 正则替换规则（每行：查找正则 = 替换结果，等号两侧必须有空格）
毫安时 = mAh
赫兹 = Hz
(?i)GPT\\s+(\\d+\\.\\d+) = GPT-\\1
";
        let _ = fs::write(rule_path, starter_rules);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phoneme_hotwords_and_blacklists_work_accurately() {
        let mut eng = HotwordEngine::new(0.85);
        eng.load_hotwords_str(
            "\
Docker | 道客 | 多克 ~~~ 通道 | 轨道 | 博客
Claude | 克劳德 | Cloud ~~~ Weather | Sky | 阿里云 | 云盘 | 天气
Gemini | 杰米尼 | 杰米奈
DeepSeek | Deep Seek | 迪普西克
PyTorch | 派托奇
",
        );
        eng.load_rules_str("(?i)GPT\\s+(\\d+\\.\\d+) = GPT-\\1\n");

        // Positive cases
        assert_eq!(
            eng.apply("我觉得克劳德和杰米尼写代码都不错，迪普西克很便宜", true, true),
            "我觉得Claude和Gemini写代码都不错，DeepSeek很便宜"
        );
        assert_eq!(
            eng.apply("用道客部署派托奇和 GPT 4.5 很方便", true, true),
            "用Docker部署PyTorch和 GPT-4.5 很方便"
        );

        // Negative cases (must NOT false-positive)
        assert_eq!(
            eng.apply("通道里的轨道需要检查一下，顺便更新一下博客", true, true),
            "通道里的轨道需要检查一下，顺便更新一下博客"
        );
        assert_eq!(
            eng.apply("阿里云和天气都不错，云盘同步也很快", true, true),
            "阿里云和天气都不错，云盘同步也很快"
        );
    }
}
