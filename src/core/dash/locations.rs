//! BaseURL elements in the same scope are independent locations. Inherit
//! the parent's choices once and only join *children* onto them.
use super::*;
use crate::core::video::discover::related;
use std::sync::atomic::{AtomicUsize, Ordering};

const MAX_LOCATIONS: usize = 8;

#[derive(Clone, Debug, Default)]
pub(super) struct Bases {
    inherited: Arc<Vec<Url>>,
    local: Option<Arc<Vec<Url>>>,
    // Shared only within this representation and manifest snapshot.
    preferred: Arc<AtomicUsize>,
}

impl Bases {
    pub(super) fn root(url: &Url) -> Self {
        let mut url = url.clone();
        url.set_fragment(None);
        Self { inherited: Arc::new(vec![url]), ..Default::default() }
    }

    fn urls(&self) -> &Arc<Vec<Url>> {
        self.local.as_ref().unwrap_or(&self.inherited)
    }

    pub(super) fn child(&self) -> Self {
        Self { inherited: self.urls().clone(), ..Default::default() }
    }

    pub(super) fn add(&mut self, text: &str) {
        let urls = Arc::make_mut(self.local.get_or_insert_with(Arc::default));
        for parent in self.inherited.iter() {
            if urls.len() >= MAX_LOCATIONS {
                break;
            }
            if let Some(mut url) = related(parent, text) {
                url.set_fragment(None);
                if !urls.contains(&url) {
                    urls.push(url);
                }
            }
        }
    }

    pub(super) fn first(&self) -> Option<&Url> {
        self.urls().first()
    }

    pub(super) fn segment(&self, link: &str, byte_range: Option<(u64, u64)>) -> Result<HlsSegment, BoxError> {
        let base = self.first().ok_or("Invalid DASH base address.")?;
        let url = resolve(base, link).ok_or("Invalid DASH media address.")?;
        // Store the bases just once per scope. Resolve backup addresses
        // lazily so large timelines don't allocate a full URL per mirror.
        let mirrors = (self.urls().len() > 1 && Url::parse(link).is_err())
            .then(|| Arc::new(Mirrors { bases: self.urls().clone(), link: link.to_owned(), preferred: self.preferred.clone() }));
        Ok(HlsSegment { url: url.into(), byte_range, mirrors, key: None })
    }
}

fn resolve(base: &Url, link: &str) -> Option<Url> {
    if link.is_empty() {
        return crate::core::video::web_url(base.as_str());
    }
    related(base, link)
}

#[derive(Debug)]
pub(crate) struct Mirrors {
    bases: Arc<Vec<Url>>,
    link: String,
    preferred: Arc<AtomicUsize>,
}

impl PartialEq for Mirrors {
    fn eq(&self, other: &Self) -> bool {
        self.link == other.link && self.bases == other.bases
    }
}
impl Eq for Mirrors {}

impl Mirrors {
    pub(crate) fn candidates(&self) -> impl Iterator<Item = (usize, Url)> + '_ {
        let first = self.preferred.load(Ordering::Relaxed);
        let mut seen = Vec::new();
        std::iter::once(first).chain((0..self.bases.len()).filter(move |i| *i != first)).filter_map(move |index| {
            let url = resolve(&self.bases[index], &self.link)?;
            if seen.contains(&url) {
                return None;
            }
            seen.push(url.clone());
            Some((index, url))
        })
    }

    pub(crate) fn succeeded(&self, index: usize) {
        self.preferred.store(index, Ordering::Relaxed);
    }
}
