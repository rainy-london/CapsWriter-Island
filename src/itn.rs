//! Chinese Inverse Text Normalization (ITN) & CJK/ASCII spacing formatter.
//! Converts spoken Chinese numbers, decimals, percentages, fractions, dates,
//! times, and ranges to clean Arabic numerals while protecting idioms.

use regex::{Captures, Regex};
use std::sync::OnceLock;

const IDIOMS: &[&str] = &[
    "正经八百", "五零二落", "五零四散", "五十步笑百步", "乌七八糟", "污七八糟",
    "四百四病", "思绪万千", "十有八九", "十之八九", "三十而立", "三十六策",
    "三十六计", "三十六行", "三五成群", "三百六十行", "三六九等", "七老八十",
    "七零八落", "七零八碎", "七七八八", "乱七八遭", "乱七八糟", "略知一二",
    "零零星星", "零七八碎", "九九归一", "二三其德", "二三其意", "无银三百两",
    "八九不离十", "百分之百", "年三十", "烂七八糟", "一点一滴", "路易十六",
    "九三学社", "五四运动", "入木三分", "九九八十一", "三七二十一",
    "十二五", "十三五", "十四五", "十五五", "十六五", "十七五", "十八五",
    "万无一失", "千方百计", "一心一意", "三心二意", "四面八方", "五湖四海",
    "七上八下", "九牛一毛", "百发百中", "千军万马", "一举两得", "一石二鸟",
    "三言两语", "五颜六色", "十全十美", "百里挑一", "一言九鼎", "一清二楚",
];

fn digit_char(c: char) -> Option<char> {
    match c {
        '零' => Some('0'),
        '一' | '幺' => Some('1'),
        '二' | '两' => Some('2'),
        '三' => Some('3'),
        '四' => Some('4'),
        '五' => Some('5'),
        '六' => Some('6'),
        '七' => Some('7'),
        '八' => Some('8'),
        '九' => Some('9'),
        '点' => Some('.'),
        _ => None,
    }
}

fn digit_val(c: char) -> u64 {
    match c {
        '零' => 0,
        '一' | '幺' => 1,
        '二' | '两' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => 0,
    }
}

fn parse_cn_int(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut total = 0u64;
    let mut section = 0u64;
    let mut num = 0u64;
    let mut saw_any = false;
    let mut last_unit = 1u64;

    for c in s.chars() {
        match c {
            '零' => {
                saw_any = true;
                last_unit = 1;
            }
            '一' | '幺' | '二' | '两' | '三' | '四' | '五' | '六' | '七' | '八' | '九' => {
                num = digit_val(c);
                saw_any = true;
            }
            '十' => {
                let v = if num == 0 { 10 } else { num * 10 };
                section += v;
                num = 0;
                last_unit = 1;
                saw_any = true;
            }
            '百' => {
                section += num.max(1) * 100;
                num = 0;
                last_unit = 10;
                saw_any = true;
            }
            '千' => {
                section += num.max(1) * 1000;
                num = 0;
                last_unit = 100;
                saw_any = true;
            }
            '万' => {
                section += num * last_unit;
                total += section.max(1) * 10_000;
                section = 0;
                num = 0;
                last_unit = 1000;
                saw_any = true;
            }
            '亿' => {
                section += num * last_unit;
                total += section.max(1) * 100_000_000;
                section = 0;
                num = 0;
                last_unit = 10_000_000;
                saw_any = true;
            }
            _ => return None,
        }
    }
    if !saw_any {
        return None;
    }
    Some(total + section + num * last_unit)
}

fn parse_cn_number_str(s: &str) -> Option<String> {
    if let Some((int_s, dec_s)) = s.split_once('点') {
        if int_s.is_empty() || dec_s.is_empty() {
            return None;
        }
        let int_str = if int_s.chars().any(|c| "十百千万亿".contains(c)) {
            parse_cn_int(int_s)?.to_string()
        } else {
            int_s.chars().map(digit_char).collect::<Option<String>>()?
        };
        let dec_str: String = dec_s.chars().map(digit_char).collect::<Option<String>>()?;
        Some(format!("{int_str}.{dec_str}"))
    } else if s.chars().any(|c| "十百千万亿".contains(c)) {
        Some(parse_cn_int(s)?.to_string())
    } else {
        s.chars().map(digit_char).collect()
    }
}

fn is_protected_idiom(full: &str, start: usize, end: usize) -> bool {
    for &idiom in IDIOMS {
        let mut search_from = 0;
        while let Some(rel) = full[search_from..].find(idiom) {
            let s = search_from + rel;
            let e = s + idiom.len();
            if !(end <= s || start >= e) {
                return true;
            }
            search_from = s + idiom.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
    }
    false
}

/// Convert spoken Chinese numbers to Arabic numerals while leaving idioms intact.
pub fn chinese_to_num(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }

    static RE_PERCENT: OnceLock<Regex> = OnceLock::new();
    static RE_FRACTION: OnceLock<Regex> = OnceLock::new();
    static RE_RATIO: OnceLock<Regex> = OnceLock::new();
    static RE_TIME: OnceLock<Regex> = OnceLock::new();
    static RE_DATE: OnceLock<Regex> = OnceLock::new();
    static RE_RANGE_1: OnceLock<Regex> = OnceLock::new();
    static RE_RANGE_2: OnceLock<Regex> = OnceLock::new();
    static RE_IP_OR_DOT: OnceLock<Regex> = OnceLock::new();
    static RE_VALUE: OnceLock<Regex> = OnceLock::new();

    let mut text = input.to_string();

    // 1. 百分之X
    let re_pct = RE_PERCENT.get_or_init(|| {
        Regex::new(r"百分之([零一二两三四五六七八九十百千万]+(?:点[零一二三四五六七八九]+)?)").unwrap()
    });
    text = replace_checked(&text, re_pct, |caps| {
        parse_cn_number_str(&caps[1]).map(|v| format!("{v}%"))
    });

    // 2. X分之Y
    let re_frac = RE_FRACTION.get_or_init(|| {
        Regex::new(r"([零一二两三四五六七八九十百千万]+(?:点[零一二三四五六七八九]+)?)分之([零一二两三四五六七八九十百千万]+(?:点[零一二三四五六七八九]+)?)").unwrap()
    });
    text = replace_checked(&text, re_frac, |caps| {
        let den = parse_cn_number_str(&caps[1])?;
        let num = parse_cn_number_str(&caps[2])?;
        Some(format!("{num}/{den}"))
    });

    // 3. X比Y (when clearly numeric, >= 2 digits or units, or preceded by space/punct)
    let re_ratio = RE_RATIO.get_or_init(|| {
        Regex::new(r"([一二两三四五六七八九十百千万]+(?:点[零一二三四五六七八九]+)?)比([一二两三四五六七八九十百千万]+(?:点[零一二三四五六七八九]+)?)").unwrap()
    });
    text = replace_checked(&text, re_ratio, |caps| {
        let a = parse_cn_number_str(&caps[1])?;
        let b = parse_cn_number_str(&caps[2])?;
        Some(format!("{a}:{b}"))
    });

    // 4. Time: 八点三十分(二十秒)
    let re_time = RE_TIME.get_or_init(|| {
        Regex::new(r"([零一二两三四五六七八九十]+)点([零一二三四五六七八九十]+)分(?:([零一二三四五六七八九十]+)秒)?").unwrap()
    });
    text = replace_checked(&text, re_time, |caps| {
        let h: u64 = parse_cn_number_str(&caps[1])?.parse().ok()?;
        let m: u64 = parse_cn_number_str(&caps[2])?.parse().ok()?;
        if h > 24 || m >= 60 {
            return None;
        }
        if let Some(sec_m) = caps.get(3) {
            let s: u64 = parse_cn_number_str(sec_m.as_str())?.parse().ok()?;
            Some(format!("{h:02}:{m:02}:{s:02}"))
        } else {
            Some(format!("{h:02}:{m:02}"))
        }
    });

    // 5. Date: 二零二五年十月三日
    let re_date = RE_DATE.get_or_init(|| {
        Regex::new(r"([零一二三四五六七八九]{2,4})年(?:([一二三四五六七八九十]{1,2})月)?(?:([一二三四五六七八九十]{1,3})([日号]))?").unwrap()
    });
    text = replace_checked(&text, re_date, |caps| {
        let mut out = format!("{}年", parse_cn_number_str(&caps[1])?);
        if let Some(m) = caps.get(2) {
            out.push_str(&format!("{}月", parse_cn_number_str(m.as_str())?));
        }
        if let Some(d) = caps.get(3) {
            let unit = caps.get(4).map(|u| u.as_str()).unwrap_or("日");
            out.push_str(&format!("{}{}", parse_cn_number_str(d.as_str())?, unit));
        }
        Some(out)
    });

    // 6. Ranges: 三五百 -> 300~500, 五六十 -> 50~60, 十五六 -> 15~16
    let re_r1 = RE_RANGE_1.get_or_init(|| {
        Regex::new(r"([二三四五六七八九])([二三四五六七八九])([十百千万亿])").unwrap()
    });
    text = replace_checked(&text, re_r1, |caps| {
        let v1 = digit_val(caps[1].chars().next()?);
        let v2 = digit_val(caps[2].chars().next()?);
        if v2 != v1 + 1 && v2 != v1 + 2 {
            return None;
        }
        match &caps[3] {
            "十" => Some(format!("{}~{}", v1 * 10, v2 * 10)),
            "百" => Some(format!("{}~{}", v1 * 100, v2 * 100)),
            "千" => Some(format!("{}~{}", v1 * 1000, v2 * 1000)),
            u => Some(format!("{v1}~{v2}{u}")),
        }
    });

    let re_r2 = RE_RANGE_2.get_or_init(|| {
        Regex::new(r"([一二三四五六七八九]?十)([一二三四五六七八九])([一二三四五六七八九])").unwrap()
    });
    text = replace_checked(&text, re_r2, |caps| {
        let base = parse_cn_int(&caps[1])?;
        let d1 = digit_val(caps[2].chars().next()?);
        let d2 = digit_val(caps[3].chars().next()?);
        if d2 != d1 + 1 {
            return None;
        }
        Some(format!("{}~{}", base + d1, base + d2))
    });

    // 7. Dotted / IP / version numbers: 幺九二点幺六八点幺点幺 -> 192.168.1.1, 六点三 -> 6.3
    let re_dot = RE_IP_OR_DOT.get_or_init(|| {
        Regex::new(r"([零幺一二两三四五六七八九十百千万]+(?:点[零幺一二三四五六七八九]+)+)").unwrap()
    });
    text = replace_checked(&text, re_dot, |caps| {
        let parts: Vec<&str> = caps[1].split('点').collect();
        if parts.len() == 2 {
            parse_cn_number_str(&caps[1])
        } else {
            let converted: Option<Vec<String>> = parts
                .iter()
                .map(|p| p.chars().map(digit_char).collect())
                .collect();
            converted.map(|v| v.join("."))
        }
    });

    // 8. Compound Chinese integers (>= 10, e.g. 十五, 两百五十, 三千六百)
    let re_val = RE_VALUE.get_or_init(|| {
        Regex::new(r"([一二两三四五六七八九十][零一二两三四五六七八九十百千万亿]*[十百千万亿][零一二两三四五六七八九十百千万亿]*|十[一二三四五六七八九])").unwrap()
    });
    text = replace_checked(&text, re_val, |caps| {
        let raw = &caps[1];
        // Avoid converting bare "十分" / "千万" / "万一" / "一直" etc.
        if matches!(raw, "十" | "百" | "千" | "万" | "亿" | "千万" | "万一" | "一百") && raw.len() <= 6 {
            if raw == "千万" || raw == "万一" {
                return None;
            }
        }
        parse_cn_int(raw).map(|v| v.to_string())
    });

    text
}

fn replace_checked<F>(text: &str, re: &Regex, f: F) -> String
where
    F: Fn(&Captures<'_>) -> Option<String>,
{
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for caps in re.captures_iter(text) {
        let m = caps.get(0).unwrap();
        if is_protected_idiom(text, m.start(), m.end()) {
            continue;
        }
        if let Some(repl) = f(&caps) {
            out.push_str(&text[last..m.start()]);
            out.push_str(&repl);
            last = m.end();
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Insert clean spaces between CJK characters and ASCII words/numbers (optional readability polish).
pub fn format_cjk_ascii_spacing(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 2 {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for i in 0..chars.len() {
        let c = chars[i];
        out.push(c);
        if i + 1 < chars.len() {
            let next = chars[i + 1];
            let c_zh = is_cjk(c);
            let n_zh = is_cjk(next);
            let c_alnum = c.is_ascii_alphanumeric();
            let n_alnum = next.is_ascii_alphanumeric();
            if (c_zh && n_alnum) || (c_alnum && n_zh) {
                out.push(' ');
            }
        }
    }
    out
}

fn is_cjk(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itn_converts_common_chinese_numbers_and_protects_idioms() {
        assert_eq!(chinese_to_num("幺九二点幺六八点幺点幺"), "192.168.1.1");
        assert_eq!(chinese_to_num("大概有三五百人参加"), "大概有300~500人参加");
        assert_eq!(chinese_to_num("十五六个苹果"), "15~16个苹果");
        assert_eq!(chinese_to_num("百分之八十五的准确率"), "85%的准确率");
        assert_eq!(chinese_to_num("二零二五年十月三日"), "2025年10月3日");
        assert_eq!(chinese_to_num("明天八点三十分开会"), "明天08:30开会");
        assert_eq!(chinese_to_num("乱七八糟，百分之百没问题，十有八九能成"), "乱七八糟，百分之百没问题，十有八九能成");
        assert_eq!(chinese_to_num("千万不要忘记"), "千万不要忘记");
        assert_eq!(chinese_to_num("大概两百五十块"), "大概250块");
    }

    #[test]
    fn cjk_ascii_spacing_is_clean() {
        assert_eq!(format_cjk_ascii_spacing("使用Qwen3模型"), "使用 Qwen3 模型");
        assert_eq!(format_cjk_ascii_spacing("GPT-4o很好用"), "GPT-4o 很好用");
    }
}
