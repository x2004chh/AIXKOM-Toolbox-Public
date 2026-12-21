use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use crate::{
    BatchMark, BatchSource, Error, Exported, Pair, Result, export_one, output_group,
    prepare_watermark,
};

#[derive(Debug)]
pub struct PairResult {
    pub pair: Pair,
    pub output_group: PathBuf,
    pub result: Result<Exported>,
}

/// Export each source × watermark independently. A retry filter selects exact
/// pairs from the same frozen inputs. Only active marks are prepared before writes.
pub fn export_batch(
    sources: &[BatchSource],
    marks: &[BatchMark],
    root: &Path,
    font: Option<&[u8]>,
    only: Option<&HashSet<Pair>>,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<PairResult>> {
    let mut plan = Vec::new();
    let mut seen = HashSet::new();
    for mark in marks {
        if !seen.insert(&mark.id) {
            return Err(Error::Invalid(
                "同一个水印只能选择一次，请合并该水印的参数。",
            ));
        }
    }
    for source in sources {
        for mark in marks {
            let pair = Pair {
                source: source.entry.path.clone(),
                watermark_id: mark.id.clone(),
            };
            if only.is_none_or(|only| only.contains(&pair)) {
                plan.push((source, mark, pair));
            }
        }
    }
    if plan.is_empty() {
        return Err(Error::Invalid("没有可导出的水印组合。"));
    }
    let mut prepared = HashMap::new();
    for (_, mark, _) in &plan {
        if let std::collections::hash_map::Entry::Vacant(slot) = prepared.entry(&mark.id) {
            mark.settings.validate()?;
            slot.insert(prepare_watermark(&mark.settings, font)?);
        }
    }
    let mut results = Vec::with_capacity(plan.len());
    for (source, mark, pair) in plan {
        if cancelled() {
            break;
        }
        let group = output_group(
            &mark.name,
            source.import_folder_group.as_deref(),
            &source.category,
        );
        let result = export_one(
            &source.entry,
            &root.join(&group),
            &prepared[&mark.id],
            &mark.settings,
        );
        results.push(PairResult {
            pair,
            output_group: group,
            result,
        });
    }
    Ok(results)
}
