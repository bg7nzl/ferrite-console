//! Toneless Mandarin syllable table and POI initials (`TMAP_FORMAT.md` §5.3).
//!
//! The initials are derived from the POI layer's pinyin string alone: split at every non-letter, segment each
//! letter run with the fewest syllables, then fewest a/o/e-initial boundaries, then the longest first syllable.

/// Every standard toneless Mandarin syllable in lower-case ASCII, sorted for binary search. `lv`/`nv` and
/// `lue`/`nue` cover the two ASCII spellings of ü; rare interjections and dialectal syllables are included so a
/// name containing one still segments sensibly.
pub const SYLLABLES: &[&str] = &[
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi", "bian", "biang",
    "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce", "cen", "ceng", "cha", "chai",
    "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong", "chou", "chu", "chua", "chuai", "chuan", "chuang",
    "chui", "chun", "chuo", "ci", "cong", "cou", "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao",
    "de", "den", "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "duang",
    "dui", "dun", "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fiao", "fo", "fou",
    "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong", "gou", "gu", "gua", "guai", "guan",
    "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang", "hao", "he", "hei", "hen", "heng", "hm", "hng", "hong",
    "hou", "hu", "hua", "huai", "huan", "huang", "hui", "hun", "huo", "ji", "jia", "jian", "jiang", "jiao", "jie",
    "jin", "jing", "jiong", "jiu", "ju", "juan", "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke", "kei", "ken",
    "keng", "kong", "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la", "lai", "lan", "lang",
    "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu", "lo", "long", "lou",
    "lu", "luan", "lue", "lun", "luo", "lv", "lve", "m", "ma", "mai", "man", "mang", "mao", "me", "mei", "men", "meng",
    "mi", "mian", "miao", "mie", "min", "ming", "miu", "mo", "mou", "mu", "n", "na", "nai", "nan", "nang", "nao", "ne",
    "nei", "nen", "neng", "ng", "ni", "nian", "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu",
    "nuan", "nue", "nuo", "nv", "nve", "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei", "pen", "peng", "pi",
    "pian", "piao", "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia", "qian", "qiang", "qiao", "qie", "qin",
    "qing", "qiong", "qiu", "qu", "quan", "que", "qun", "ran", "rang", "rao", "re", "ren", "reng", "ri", "rong", "rou",
    "ru", "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san", "sang", "sao", "se", "sen", "seng", "sha", "shai",
    "shan", "shang", "shao", "she", "shei", "shen", "sheng", "shi", "shou", "shu", "shua", "shuai", "shuan", "shuang",
    "shui", "shun", "shuo", "si", "song", "sou", "su", "suan", "sui", "sun", "suo", "ta", "tai", "tan", "tang", "tao",
    "te", "tei", "teng", "ti", "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui", "tun", "tuo", "wa",
    "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wu", "xi", "xia", "xian", "xiang", "xiao", "xie", "xin", "xing",
    "xiong", "xiu", "xu", "xuan", "xue", "xun", "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong",
    "you", "yu", "yuan", "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen", "zeng", "zha", "zhai",
    "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong", "zhou", "zhu", "zhua", "zhuai", "zhuan",
    "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan", "zui", "zun", "zuo",
];

/// Whether `s` (lower-case ASCII) is in the syllable table.
pub fn is_syllable(s: &str) -> bool {
    SYLLABLES.binary_search(&s).is_ok()
}

/// The initials of a POI's pinyin: upper-case first letters of its syllables, at most 16 bytes.
pub fn initials(pinyin: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut run = String::new();
    for c in pinyin.chars() {
        if c.is_ascii_alphabetic() {
            run.push(c.to_ascii_lowercase());
        } else {
            push_run(&run, &mut out);
            run.clear();
            if out.len() >= 16 {
                break;
            }
        }
    }
    if out.len() < 16 {
        push_run(&run, &mut out);
    }
    out.truncate(16);
    out
}

fn push_run(run: &str, out: &mut Vec<u8>) {
    if run.is_empty() || out.len() >= 16 {
        return;
    }
    let n = run.len();
    const INF: usize = usize::MAX / 4;
    // dp[i] = (syllables, a/o/e-initial boundaries, first syllable length) for run[i..], and choice[i] its end.
    let mut dp = vec![(INF, INF, 0usize); n + 1];
    let mut choice = vec![0usize; n + 1];
    dp[n] = (0, 0, 0);
    for i in (0..n).rev() {
        let mut best: Option<(usize, usize, usize, usize)> = None;
        for j in i + 1..=n {
            if dp[j].0 >= INF || !is_syllable(&run[i..j]) {
                continue;
            }
            let count = 1 + dp[j].0;
            let ae = dp[j].1 + usize::from(j < n && matches!(run.as_bytes()[j], b'a' | b'o' | b'e'));
            let len = j - i;
            let better = match best {
                None => true,
                Some((bc, ba, bl, _)) => (count, ae) < (bc, ba) || ((count, ae) == (bc, ba) && len > bl),
            };
            if better {
                best = Some((count, ae, len, j));
            }
        }
        if let Some((c, ae, len, next)) = best {
            dp[i] = (c, ae, len);
            choice[i] = next;
        }
    }
    if dp[0].0 >= INF {
        for b in run.bytes() {
            if out.len() >= 16 {
                return;
            }
            out.push(b.to_ascii_uppercase());
        }
        return;
    }
    let mut i = 0;
    while i < n && out.len() < 16 {
        out.push(run.as_bytes()[i].to_ascii_uppercase());
        i = choice[i];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(py: &str) -> String {
        String::from_utf8(initials(py)).unwrap()
    }

    #[test]
    fn the_table_is_sorted_unique_lowercase_ascii() {
        assert!(SYLLABLES.windows(2).all(|w| w[0] < w[1]));
        assert!(SYLLABLES.iter().all(|s| s.bytes().all(|b| b.is_ascii_lowercase())));
        for s in ["a", "zhuang", "shuang", "xian", "lue", "nue", "lv", "nv", "ng"] {
            assert!(is_syllable(s), "{s}");
        }
    }

    #[test]
    fn spec_examples() {
        assert_eq!(text("Beijing"), "BJ");
        assert_eq!(text("Zhaoqing Shi"), "ZQS");
        assert_eq!(text("Sanshuixi"), "SSX");
        assert_eq!(text("Shi'er"), "SE");
        assert_eq!(text("Yinzhan'ao"), "YZA");
        assert_eq!(text("Fenshui'ao(Fenshui Ling)"), "FSAFSL");
        assert_eq!(text("Jinan"), "JN");
    }

    #[test]
    fn more_place_names() {
        assert_eq!(text("Dachong"), "DC");
        assert_eq!(text("Dinghu"), "DH");
        assert_eq!(text("Dongguan Zhan"), "DGZ");
        assert_eq!(text("Foshan Dong"), "FSD");
        assert_eq!(text("Guangmingxinqu Guanliweiyuanhui"), "GMXQGLWYH");
        assert_eq!(text("Zhongshan Shi"), "ZSS");
        assert_eq!(text("Sanzao Yunhe"), "SZYH");
    }

    #[test]
    fn hard_boundaries_uppercase_digits_and_parentheses() {
        assert_eq!(text("Fenshui'ao (Fenshui Ling)"), "FSAFSL");
        assert_eq!(text("Dakan ShanMa Shan"), "DKSMS");
        assert_eq!(text("SangzhouHuangmao Shan"), "SZHMS");
        assert_eq!(text(""), "");
        assert_eq!(text("  - ' "), "");
        assert_eq!(text("123"), "");
        assert_eq!(text("A1B"), "AB");
        assert_eq!(text("xian"), "X");
        assert_eq!(text("xi'an"), "XA");
        assert_eq!(text("XiAn"), "X");
    }

    #[test]
    fn a_run_with_no_segmentation_takes_each_letter() {
        assert_eq!(text("Xyz"), "XYZ");
        assert_eq!(text("abcq"), "ABCQ");
        assert_eq!(text("Kwai"), "KWAI");
    }

    #[test]
    fn initials_are_capped_at_16() {
        let long = "a".repeat(40);
        assert_eq!(initials(&long).len(), 16);
        let many = "Beijing Shanghai Guangzhou Shenzhen".to_string();
        assert_eq!(text(&many), "BJSHGZSZ");
        let longer = "Beijing Shanghai Guangzhou Shenzhen Beijing Shanghai Guangzhou Shenzhen".to_string();
        assert_eq!(text(&longer), "BJSHGZSZBJSHGZSZ");
    }
}
