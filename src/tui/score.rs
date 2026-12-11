use anyhow::{Result, bail};

pub(super) fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}

pub(super) fn visual(text: &str, width: usize) -> String {
    let mut output = Vec::new();
    for paragraph in text.lines() {
        if paragraph.is_empty() {
            output.push(String::new());
            continue;
        }
        for line in textwrap::wrap(paragraph, width.max(1)) {
            let bidi = unicode_bidi::BidiInfo::new(&line, None);
            for paragraph in &bidi.paragraphs {
                output.push(
                    bidi.reorder_line(paragraph, paragraph.range.clone())
                        .into_owned(),
                );
            }
        }
    }
    output.join("\n")
}

fn distance<T: Eq>(a: &[T], b: &[T]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let old = row[j + 1];
            row[j + 1] = (row[j] + 1)
                .min(old + 1)
                .min(diagonal + usize::from(x != y));
            diagonal = old;
        }
    }
    row[b.len()]
}

/// Folds spelling choices heimish writers make freely, applied to both sides alike, so a
/// score counts recognition mistakes rather than orthography: contracted pronouns and
/// titles (כ'/מ'/ס'/ר'), and the optional silent ה after ע/א (זעהן = זען, יאהרן = יארן).
fn heimish_variants(normalized: &str) -> String {
    normalized
        .split_whitespace()
        .map(|word| match word {
            "כ" => "איך".to_owned(),
            "מ" => "מען".to_owned(),
            "ס" => "עס".to_owned(),
            "ר" => "רבי".to_owned(),
            _ => {
                let chars: Vec<char> = word.chars().collect();
                chars
                    .iter()
                    .enumerate()
                    .filter(|&(i, &c)| {
                        !(c == 'ה'
                            && i > 0
                            && matches!(chars[i - 1], 'ע' | 'א')
                            && i + 1 < chars.len())
                    })
                    .map(|(_, &c)| c)
                    .collect()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn errors(reference: &str, hypothesis: &str) -> Result<(f64, f64)> {
    let a = heimish_variants(&crate::knowledge::normalize(reference));
    let b = heimish_variants(&crate::knowledge::normalize(hypothesis));
    let aw = a.split_whitespace().collect::<Vec<_>>();
    let bw = b.split_whitespace().collect::<Vec<_>>();
    // Character errors ignore word breaks: heimish spelling joins and splits words freely.
    let ac = a.chars().filter(|c| !c.is_whitespace()).collect::<Vec<_>>();
    let bc = b.chars().filter(|c| !c.is_whitespace()).collect::<Vec<_>>();
    if aw.is_empty() {
        bail!("A nonempty reference is required");
    }
    Ok((
        distance(&aw, &bw) as f64 / aw.len() as f64,
        distance(&ac, &bc) as f64 / ac.len() as f64,
    ))
}
