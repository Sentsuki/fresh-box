// 按 sing-box 的宽松语法解析档案内容。
//
// sing-box 的配置解析器（`common/json` 里那份改过的 encoding/json）接受 `//`、
// `#`、`/* */` 注释和尾逗号，而档案导入时的校验走的正是它。这边以前用严格的
// `serde_json` 读同一份内容，于是带注释的配置导得进来、却永远启动不了。
//
// 只在**读取**时处理，磁盘上仍是用户的原文 —— 「打开配置文件」里注释还在，
// 已经导入的旧档案也不用重新导入。

use serde_json::Value;

/// 解析一份档案内容。报错的行列号对应用户的原文（见 [`to_strict_json`]）。
pub fn parse_profile_config(content: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(&to_strict_json(content))
}

/// 把注释和尾逗号换成等长的空格，其余逐字节保留。
///
/// 换成空格而不是删掉，是为了让 `serde_json` 报的行列号仍然对得上原文。
fn to_strict_json(content: &str) -> String {
    let mut bytes = content.as_bytes().to_vec();
    // 上一个有意义的字节如果是逗号，记住它的位置 —— 后面紧跟 `}`/`]` 就是尾逗号。
    let mut pending_comma = None;
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                pending_comma = None;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    // 转义符连同它后面那个字节一起跳过，`\"` 不会被当成结尾。
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'#' => i = blank_line_comment(&mut bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => i = blank_line_comment(&mut bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = bytes[i + 2..]
                    .windows(2)
                    .position(|pair| pair == b"*/")
                    .map(|offset| i + 2 + offset + 2);
                // 没有结尾的块注释原样留下，让 `serde_json` 指着它报错。
                let Some(end) = end else { break };
                blank(&mut bytes[i..end]);
                i = end;
            }
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b',' => {
                pending_comma = Some(i);
                i += 1;
            }
            b'}' | b']' => {
                if let Some(comma) = pending_comma.take() {
                    bytes[comma] = b' ';
                }
                i += 1;
            }
            _ => {
                pending_comma = None;
                i += 1;
            }
        }
    }

    // 只把整段注释和 ASCII 逗号换成了空格，不会切断多字节字符。
    String::from_utf8(bytes).unwrap_or_else(|_| content.to_string())
}

/// 抹掉从 `start` 到行尾的注释，返回行尾的位置。
fn blank_line_comment(bytes: &mut [u8], start: usize) -> usize {
    let end = bytes[start..]
        .iter()
        .position(|b| matches!(b, b'\n' | b'\r'))
        .map_or(bytes.len(), |offset| start + offset);
    blank(&mut bytes[start..end]);
    end
}

fn blank(bytes: &mut [u8]) {
    for byte in bytes {
        if !matches!(byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parsed(content: &str) -> Value {
        parse_profile_config(content).expect("should parse")
    }

    #[test]
    fn strict_json_is_untouched() {
        let content = r#"{"a": [1, 2], "b": {"c": null}}"#;
        assert_eq!(to_strict_json(content), content);
    }

    #[test]
    fn every_comment_style_sing_box_accepts_is_accepted() {
        assert_eq!(parsed("{\n// 行注释\n\"a\": 1}"), json!({ "a": 1 }));
        assert_eq!(parsed("{# hash\r\n\"a\": 1}"), json!({ "a": 1 }));
        assert_eq!(parsed("{/* 块 ** \n 注释 */\"a\": 1}"), json!({ "a": 1 }));
        assert_eq!(parsed("{\"a\": 1} // 文件末尾"), json!({ "a": 1 }));
    }

    #[test]
    fn trailing_commas_are_accepted_even_before_a_comment() {
        assert_eq!(parsed(r#"{"a": [1, 2,],}"#), json!({ "a": [1, 2] }));
        assert_eq!(parsed("{\"a\": 1, // last\n}"), json!({ "a": 1 }));
    }

    #[test]
    fn strings_that_look_like_comments_are_left_alone() {
        // 配置里到处是 URL —— 误伤它们比不支持注释更糟。
        let content = r##"{"url": "https://a/b#c", "q": "\"// x,}", "g": "/* */", "p": "C:\\"}"##;
        assert_eq!(
            parsed(content),
            json!({ "url": "https://a/b#c", "q": "\"// x,}", "g": "/* */", "p": "C:\\" })
        );
    }

    #[test]
    fn errors_point_at_the_original_position() {
        let error = parse_profile_config("{\n/* 注释\n*/ \"a\": oops}").expect_err("invalid");
        assert_eq!(error.line(), 3);
    }

    #[test]
    fn malformed_input_is_an_error_rather_than_a_panic() {
        for content in [
            "",
            "{",
            "\"",
            "\"\\",
            "/",
            "/*",
            "/*/",
            "{\"a\": 1 /* open }",
            "{,",
        ] {
            assert!(parse_profile_config(content).is_err(), "{content:?}");
        }
    }
}
