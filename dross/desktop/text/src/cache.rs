//! Bounded glyph mask cache. A miss rasterizes under soft float, so hits matter.
use crate::FontId;
use alloc::{collections::BTreeMap, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct GlyphKey {
    pub font: FontId,
    pub glyph: u32,
    /// Size in 1/64 pixels.
    pub size: u32,
    /// Horizontal position within the pixel, in quarters.
    pub subpixel: u8,
}

pub(crate) struct Mask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

struct Entry {
    /// `None` when the glyph has no outline to draw; remembered so it isn't retried.
    mask: Option<Mask>,
    last_used: u64,
}

// Map node, key and bookkeeping overhead per glyph, so empty glyphs still count.
const ENTRY_COST: usize = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub bytes: usize,
    pub entries: usize,
}

pub(crate) struct GlyphCache {
    entries: BTreeMap<GlyphKey, Entry>,
    limit: usize,
    clock: u64,
    stats: CacheStats,
}
impl GlyphCache {
    pub fn new(limit: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            limit,
            clock: 0,
            stats: CacheStats::default(),
        }
    }

    pub fn get_or_insert(
        &mut self,
        key: GlyphKey,
        render: impl FnOnce() -> Option<Mask>,
    ) -> Option<&Mask> {
        self.clock += 1;
        if !self.entries.contains_key(&key) {
            self.stats.misses += 1;
            let mask = render();
            let cost = ENTRY_COST + mask.as_ref().map_or(0, |m| m.coverage.len());
            self.evict_for(cost);
            self.stats.bytes += cost;
            self.entries.insert(
                key,
                Entry {
                    mask,
                    last_used: self.clock,
                },
            );
        } else {
            self.stats.hits += 1;
        }
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = self.clock;
        entry.mask.as_ref()
    }

    /// Drops least recently used glyphs down to 3/4 of the limit. Whole-map work, but it
    /// runs only after a quarter of the budget has been refilled by misses.
    fn evict_for(&mut self, cost: usize) {
        if self.stats.bytes + cost <= self.limit {
            return;
        }
        let target = (self.limit / 4 * 3).saturating_sub(cost);
        let mut ages: Vec<(u64, GlyphKey)> = self
            .entries
            .iter()
            .map(|(k, e)| (e.last_used, *k))
            .collect();
        ages.sort_unstable();
        for (_, key) in ages {
            if self.stats.bytes <= target {
                break;
            }
            if let Some(entry) = self.entries.remove(&key) {
                self.stats.bytes -= ENTRY_COST + entry.mask.map_or(0, |m| m.coverage.len());
                self.stats.evictions += 1;
            }
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.entries.len(),
            ..self.stats
        }
    }
}
