//! Traducción de los bloques reconocidos por el OCR local: sólo texto (la imagen no sale del
//! equipo), en streaming, una línea `n|traducción` por bloque.

use anyhow::Result;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::claude::ClaudeClient;
use super::Delta;
use crate::lang::Lang;

fn target_name(target: Lang) -> &'static str {
    match target {
        Lang::Es => "Spanish",
        Lang::En => "English",
    }
}

pub fn prompt(blocks: &[String], target: Lang) -> String {
    let lang = target_name(target);
    let mut p = format!(
        "You translate text that OCR read from a screenshot.\n\
         Target language: {lang}.\n\
         Rules:\n\
         - Write every numbered block in {lang}, even short ones, titles and fragments.\n\
         - The OCR may have small errors: fix obvious ones, using the other blocks as context.\n\
         - Keep names, @usernames, URLs, numbers and emoji. Translate the words of hashtags and keep the # sign.\n\
         - Only a block that is already written in {lang} is repeated unchanged.\n\
         Output: exactly one line per block, in the same order, written as `n|translation`, and nothing else.\n\n\
         Blocks:\n"
    );
    for (i, b) in blocks.iter().enumerate() {
        let one_line = b.replace(['\n', '\r'], " ");
        p.push_str(&format!("{}|{}\n", i + 1, one_line.trim()));
    }
    p
}

/// Petición de sólo texto. Haiku 5.5 acepta `thinking: disabled` con effort `low`: es lo más rápido
/// para una traducción directa.
pub fn body(model: &str, blocks: &[String], target: Lang) -> Value {
    let chars: usize = blocks.iter().map(|b| b.chars().count()).sum();
    // El español ocupa ~3 tokens por carácter japonés; holgura de sobra para no cortar.
    let max_tokens = (1024 + chars * 4).min(16_000);
    json!({
        "model": model,
        "stream": true,
        "max_tokens": max_tokens,
        "thinking": {"type": "disabled"},
        "output_config": {"effort": "low"},
        "messages": [{"role": "user", "content": prompt(blocks, target)}],
    })
}

/// Junta los fragmentos del stream y entrega cada línea `n|texto` completa (`n` desde 0).
#[derive(Default)]
pub struct LineParser {
    buf: String,
}

impl LineParser {
    pub fn push(&mut self, chunk: &str, mut on: impl FnMut(usize, String)) {
        self.buf.push_str(chunk);
        while let Some(nl) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=nl).collect();
            if let Some(parsed) = parse_line(&line) {
                on(parsed.0, parsed.1);
            }
        }
    }

    pub fn finish(&mut self, mut on: impl FnMut(usize, String)) {
        let rest = std::mem::take(&mut self.buf);
        if let Some(parsed) = parse_line(&rest) {
            on(parsed.0, parsed.1);
        }
    }
}

fn parse_line(line: &str) -> Option<(usize, String)> {
    let line = line.trim().trim_start_matches('`');
    let (n, text) = line.split_once('|')?;
    let n: usize = n.trim().parse().ok()?;
    let text = text.trim().trim_end_matches('`').trim();
    (n >= 1 && !text.is_empty()).then(|| (n - 1, text.to_owned()))
}

pub async fn translate(
    llm: &ClaudeClient,
    blocks: &[String],
    target: Lang,
    cancel: &CancellationToken,
    mut on: impl FnMut(usize, String),
) -> Result<()> {
    let mut parser = LineParser::default();
    llm.stream_message(&body(llm.model(), blocks, target), cancel, |d| {
        if let Delta::Content(t) = d {
            parser.push(t, &mut on);
        }
    })
    .await?;
    parser.finish(&mut on);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuerpo_y_prompt() {
        let blocks = vec!["本当パンチ君\nよく頑張った".to_owned(), "#がんばれパンチ".to_owned()];
        let b = body("claude-haiku-5-5", &blocks, Lang::Es);
        assert_eq!(b["thinking"]["type"], "disabled");
        assert_eq!(b["output_config"]["effort"], "low");
        assert!(b.get("temperature").is_none());
        let p = b["messages"][0]["content"].as_str().unwrap();
        assert!(p.contains("Target language: Spanish."));
        assert!(p.contains("1|本当パンチ君 よく頑張った\n2|#がんばれパンチ\n"));
    }

    #[test]
    fn lineas_en_streaming() {
        let mut got = Vec::new();
        let mut p = LineParser::default();
        for chunk in ["1|Punch, ¡lo hi", "ciste muy bien!\n2", "| #ÁnimoPunch\nbasura\n", "3|últi", "ma"] {
            p.push(chunk, |i, t| got.push((i, t)));
        }
        p.finish(|i, t| got.push((i, t)));
        assert_eq!(
            got,
            [
                (0, "Punch, ¡lo hiciste muy bien!".to_owned()),
                (1, "#ÁnimoPunch".to_owned()),
                (2, "última".to_owned())
            ]
        );
        assert_eq!(parse_line("0|nada"), None);
        assert_eq!(parse_line("`4|con comillas`"), Some((3, "con comillas".to_owned())));
    }
}
