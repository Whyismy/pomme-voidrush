//! The packs a server pushes and what it is told about each, vanilla
//! `ServerPackManager`: every change of a pack's state is reported, and a
//! finished reload reports every pack in it, those already active included.
//! The downloads and the reloads themselves are [`super::core`]'s to run.

use std::path::PathBuf;

use uuid::Uuid;

use crate::net::sender::PackStatus as Action;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Download {
    Requested,
    Pending,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Activation {
    Inactive,
    Pending,
    Active,
}

/// Why a pack is to go, `ServerPackManager.RemovalReason`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Removal {
    /// The server popped it or pushed its replacement: it isn't told.
    ByServer,
    DownloadFailed,
    ActivationFailed,
    Discarded,
}

impl Removal {
    fn response(self) -> Option<Action> {
        match self {
            Self::ByServer => None,
            Self::DownloadFailed => Some(Action::FailedDownload),
            Self::ActivationFailed => Some(Action::FailedReload),
            Self::Discarded => Some(Action::Discarded),
        }
    }
}

struct ServerPack {
    id: Uuid,
    url: String,
    hash: String,
    download: Download,
    activation: Activation,
    removal: Option<Removal>,
    /// Where it was unpacked; `None` for a download that is no pack.
    dir: Option<PathBuf>,
}

impl ServerPack {
    fn remove(&mut self, why: Removal) {
        self.removal.get_or_insert(why);
    }
}

/// A pack to fetch.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PackRequest {
    pub id: Uuid,
    pub url: String,
    pub hash: String,
}

/// What a request came to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PackDownload {
    /// Fetched, and unpacked into `dir` unless it is no pack.
    Fetched {
        dir: Option<PathBuf>,
    },
    Failed,
}

/// What the caller is to start.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PackWork {
    /// Fetch these, then [`ServerPacks::downloaded`].
    Download(Vec<PackRequest>),
    /// Load exactly these server packs, lowest first, then
    /// [`ServerPacks::reloaded`].
    Reload(Vec<(Uuid, PathBuf)>),
}

#[derive(Default)]
pub struct ServerPacks {
    packs: Vec<ServerPack>,
    downloading: bool,
    reloading: bool,
    responses: Vec<(Uuid, Action)>,
}

impl ServerPacks {
    /// `ClientCommonPacketListenerImpl.handleResourcePackPush`, with the
    /// server's packs allowed: Pomme has no prompt to answer.
    pub fn push(&mut self, id: Uuid, url: String, hash: String) {
        if !reqwest::Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
            self.responses.push((id, Action::InvalidUrl));
            return;
        }
        for pack in self.packs.iter_mut().filter(|p| p.id == id) {
            pack.remove(Removal::ByServer);
        }
        self.responses.push((id, Action::Accepted));
        self.packs.push(ServerPack {
            id,
            url,
            hash,
            download: Download::Requested,
            activation: Activation::Inactive,
            removal: None,
            dir: None,
        });
    }

    /// Drops one pack, or all of them.
    pub fn pop(&mut self, id: Option<Uuid>) {
        for pack in &mut self.packs {
            if id.is_none_or(|id| id == pack.id) {
                pack.remove(Removal::ByServer);
            }
        }
    }

    /// Forgets everything: the connection is gone, and with it whoever would
    /// be told.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The answers for the server so far, in order.
    pub fn take_responses(&mut self) -> Vec<(Uuid, Action)> {
        std::mem::take(&mut self.responses)
    }

    /// `ServerPackManager.tick`: what to start next, one thing at a time. A
    /// reload waits for every download.
    pub fn tick(&mut self) -> Option<PackWork> {
        if self.downloading || self.reloading {
            return None;
        }
        let requests: Vec<_> = self
            .packs
            .iter_mut()
            .filter(|p| p.removal.is_none() && p.download == Download::Requested)
            .map(|p| {
                p.download = Download::Pending;
                PackRequest {
                    id: p.id,
                    url: p.url.clone(),
                    hash: p.hash.clone(),
                }
            })
            .collect();
        let work = if requests.is_empty() {
            self.reload_if_needed().map(PackWork::Reload)
        } else {
            self.downloading = true;
            Some(PackWork::Download(requests))
        };
        self.drop_removed();
        work
    }

    /// A batch of downloads ended. One that failed takes every pack not yet
    /// active with it, `ServerPackManager.onDownload`.
    pub fn downloaded(&mut self, results: Vec<(Uuid, PackDownload)>) {
        self.downloading = false;
        let failed = |id| {
            results
                .iter()
                .any(|(done, result)| *done == id && *result == PackDownload::Failed)
        };
        if results.iter().any(|(_, r)| *r == PackDownload::Failed) {
            for pack in &mut self.packs {
                if pack.activation != Activation::Active {
                    pack.remove(if failed(pack.id) {
                        Removal::DownloadFailed
                    } else {
                        Removal::Discarded
                    });
                }
            }
        }
        for (id, result) in results {
            let PackDownload::Fetched { dir } = result else {
                continue;
            };
            let Some(pack) = self
                .packs
                .iter_mut()
                .find(|p| p.id == id && p.download == Download::Pending)
            else {
                continue;
            };
            pack.download = Download::Done;
            pack.dir = dir;
            if pack.removal.is_none() {
                self.responses.push((id, Action::Downloaded));
            }
        }
    }

    /// The reload ended, `PackReloadConfig.Callbacks`.
    pub fn reloaded(&mut self, ok: bool) {
        if !std::mem::take(&mut self.reloading) {
            return;
        }
        if !ok {
            self.fail_activation();
            return;
        }
        for pack in &mut self.packs {
            // An active pack the reload left out was removed from it.
            pack.activation = match pack.activation {
                Activation::Active if pack.removal.is_some() => Activation::Inactive,
                Activation::Pending | Activation::Active => Activation::Active,
                Activation::Inactive => continue,
            };
            if pack.removal.is_none() {
                self.responses.push((pack.id, Action::SuccessfullyLoaded));
            }
        }
    }

    /// `ServerPackManager.triggerReloadIfNeeded`: the packs to load, when they
    /// aren't what is loaded.
    fn reload_if_needed(&mut self) -> Option<Vec<(Uuid, PathBuf)>> {
        let mut needed = false;
        for pack in &mut self.packs {
            let ready = pack.removal.is_none() && pack.download == Download::Done;
            match pack.activation {
                Activation::Inactive if ready => {
                    pack.activation = Activation::Pending;
                    needed = true;
                }
                Activation::Active if !ready => needed = true,
                _ => {}
            }
        }
        if !needed {
            return None;
        }
        // `DownloadedPackSource.startReload`: with one that is no pack, the
        // active ones are loaded alone.
        if self
            .packs
            .iter()
            .any(|p| p.activation == Activation::Pending && p.dir.is_none())
        {
            self.fail_activation();
        }
        self.reloading = true;
        Some(
            self.packs
                .iter()
                .filter(|p| p.activation != Activation::Inactive && p.removal.is_none())
                .filter_map(|p| Some((p.id, p.dir.clone()?)))
                .collect(),
        )
    }

    fn fail_activation(&mut self) {
        for pack in &mut self.packs {
            match pack.activation {
                Activation::Active => {}
                Activation::Pending => {
                    pack.activation = Activation::Inactive;
                    pack.remove(Removal::ActivationFailed);
                }
                Activation::Inactive => pack.remove(Removal::Discarded),
            }
        }
    }

    /// `ServerPackManager.cleanupRemovedPacks`.
    fn drop_removed(&mut self) {
        let responses = &mut self.responses;
        self.packs.retain(|pack| {
            let Some(why) = pack
                .removal
                .filter(|_| pack.activation == Activation::Inactive)
            else {
                return true;
            };
            responses.extend(why.response().map(|action| (pack.id, action)));
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Uuid = Uuid::from_u128(1);
    const B: Uuid = Uuid::from_u128(2);

    fn push(packs: &mut ServerPacks, id: Uuid) {
        packs.push(id, "http://localhost/pack.zip".into(), String::new());
    }

    fn fetched(id: Uuid) -> (Uuid, PackDownload) {
        let dir = Some(PathBuf::from(id.to_string()));
        (id, PackDownload::Fetched { dir })
    }

    /// Runs `packs` until it has nothing left to do, every download going the
    /// way `outcome` says; returns what the server was told and the reloads.
    fn settle(
        packs: &mut ServerPacks,
        outcome: impl Fn(Uuid) -> (Uuid, PackDownload),
    ) -> (Vec<(Uuid, Action)>, Vec<Vec<Uuid>>) {
        let mut reloads = Vec::new();
        while let Some(work) = packs.tick() {
            match work {
                PackWork::Download(requests) => {
                    packs.downloaded(requests.into_iter().map(|r| outcome(r.id)).collect());
                }
                PackWork::Reload(dirs) => {
                    reloads.push(dirs.into_iter().map(|(id, _)| id).collect());
                    packs.reloaded(true);
                }
            }
        }
        (packs.take_responses(), reloads)
    }

    #[test]
    fn a_pack_reports_each_step() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        assert_eq!(
            settle(&mut packs, fetched),
            (
                vec![
                    (A, Action::Accepted),
                    (A, Action::Downloaded),
                    (A, Action::SuccessfullyLoaded),
                ],
                vec![vec![A]]
            )
        );
        assert_eq!(packs.tick(), None);
    }

    #[test]
    fn a_reload_reports_every_pack_in_it() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        settle(&mut packs, fetched);
        push(&mut packs, B);
        assert_eq!(
            settle(&mut packs, fetched).0,
            [
                (B, Action::Accepted),
                (B, Action::Downloaded),
                (A, Action::SuccessfullyLoaded),
                (B, Action::SuccessfullyLoaded),
            ]
        );
        // Taking one away is a reload of the other, and no word of the first.
        packs.pop(Some(A));
        assert_eq!(
            settle(&mut packs, fetched),
            (vec![(B, Action::SuccessfullyLoaded)], vec![vec![B]])
        );
        packs.pop(None);
        assert_eq!(settle(&mut packs, fetched), (vec![], vec![vec![]]));
        assert!(packs.packs.is_empty());
    }

    #[test]
    fn packs_pushed_together_load_together() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        push(&mut packs, B);
        assert_eq!(settle(&mut packs, fetched).1, [[A, B]]);
    }

    #[test]
    fn a_failed_download_discards_what_was_not_loaded() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        push(&mut packs, B);
        let (responses, reloads) = settle(&mut packs, |id| {
            if id == A {
                (id, PackDownload::Failed)
            } else {
                fetched(id)
            }
        });
        assert_eq!(
            responses,
            [
                (A, Action::Accepted),
                (B, Action::Accepted),
                (A, Action::FailedDownload),
                (B, Action::Discarded),
            ]
        );
        assert!(reloads.is_empty());
    }

    #[test]
    fn a_download_that_is_no_pack_fails_to_load() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        let (responses, _) = settle(&mut packs, |id| (id, PackDownload::Fetched { dir: None }));
        assert_eq!(
            responses,
            [
                (A, Action::Accepted),
                (A, Action::Downloaded),
                (A, Action::FailedReload),
            ]
        );
    }

    #[test]
    fn a_failed_reload_is_reported() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        packs.tick();
        packs.downloaded(vec![fetched(A)]);
        assert!(matches!(packs.tick(), Some(PackWork::Reload(_))));
        packs.reloaded(false);
        assert_eq!(packs.tick(), None);
        assert_eq!(
            packs.take_responses().last(),
            Some(&(A, Action::FailedReload))
        );
    }

    #[test]
    fn a_pack_pushed_again_replaces_itself_quietly() {
        let mut packs = ServerPacks::default();
        push(&mut packs, A);
        settle(&mut packs, fetched);
        push(&mut packs, A);
        assert_eq!(
            settle(&mut packs, fetched),
            (
                vec![
                    (A, Action::Accepted),
                    (A, Action::Downloaded),
                    (A, Action::SuccessfullyLoaded),
                ],
                vec![vec![A]]
            )
        );
        assert_eq!(packs.packs.len(), 1);
    }

    #[test]
    fn only_http_addresses_are_fetched() {
        let mut packs = ServerPacks::default();
        for url in ["", "pack.zip", "file:///c:/pack.zip", "level://pack"] {
            packs.push(A, url.into(), String::new());
            assert_eq!(packs.take_responses(), [(A, Action::InvalidUrl)], "{url}");
        }
        assert_eq!(packs.tick(), None);
    }
}
