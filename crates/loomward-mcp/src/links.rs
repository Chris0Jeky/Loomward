//! `links`: what links into a folder, and where the links in it lead (LW-157).
use super::{service_error, Host};
use loomward_service::{ClientLinks, LinkPlace, LinkPoint, LinkState};
use serde_json::{json, Value};
use std::time::Instant;

pub(super) const LINKS: u64 = 50;
/// As in `copies`: what the lines may take in the response, twice over.
const ROOM: usize = 200_000;
const BASIS: &str = "Junctions and symbolic links as scans noted them, followed on paper only: nothing was opened again. links_in stand elsewhere and lead to this folder (here), to something inside it (inside) or to a folder around it (around, a whole drive for example): programs may use this folder by them. links_out stand in this folder and lead out of it, as after a folder was moved to another drive. bytes is the size of the target, at least that much when complete is false, null when not known. links_within stay inside. An empty links_in means none was seen, not that there is none: links_unknown may lead here, with too_many_links not all were looked at, roots_not_whole had parts that no scan has read, and links made or moved since oldest_whole_scan may be missing (null: some root was never read whole, so any may). Not known here at all: links outside this grant, links that go on through a link outside it, network shares and substituted drive letters, disks whose letter was changed since they were granted, hard links, shortcuts, settings, and programs that know the path. outside: the target is not in this grant. missing: nothing stood there at the last scan. circle: the links lead round.";

impl Host {
    pub(super) fn links(&mut self, reference: &str, limit: usize) -> Result<Value, String> {
        let node = self.resolve(reference)?.node_id;
        let node = node.ok_or("expected a folder reference")?;
        let service = self.service();
        let found = service.client_links(&self.args.principal, &node, limit);
        self.last_call = Instant::now();
        self.check_stamp()?;
        let found = found.map_err(service_error)?;
        // The two lists take turns, so long names in one do not use up the room of the other.
        let mut room = ROOM;
        let (mut into, mut out_of) = (Vec::new(), Vec::new());
        for n in 0..found.into.len().max(found.out_of.len()) {
            for outgoing in [false, true] {
                let list = if outgoing { &mut out_of } else { &mut into };
                if list.len() != n {
                    continue;
                }
                let line = match outgoing {
                    false => self.incoming(&found, n)?,
                    true => self.outgoing(&found, n)?,
                };
                let Some(line) = line else { continue };
                if let Some(left) = room.checked_sub(super::copies::encoded(&line)) {
                    room = left;
                    list.push(line);
                }
            }
        }
        self.check_stamp()?;
        Ok(json!({
            "reference":reference,
            "more_links_in":found.more_into + found.into.len() - into.len(),
            "more_links_out":found.more_out_of + found.out_of.len() - out_of.len(),
            "links_in":into, "links_out":out_of, "links_within":found.within,
            "links_unknown":found.unknown, "roots_not_whole":found.roots_not_whole,
            "too_many_links":found.cut, "oldest_whole_scan":found.oldest_scan, "basis":BASIS,
        }))
    }

    fn incoming(&mut self, found: &ClientLinks, n: usize) -> Result<Option<Value>, String> {
        let Some(link) = found.into.get(n) else {
            return Ok(None);
        };
        let mut line = self.link_place(&link.link)?;
        line["points"] = json!(match link.points {
            LinkPoint::Here => "here",
            LinkPoint::Inside => "inside",
            LinkPoint::Around => "around",
        });
        Ok(Some(line))
    }

    fn outgoing(&mut self, found: &ClientLinks, n: usize) -> Result<Option<Value>, String> {
        let Some(link) = found.out_of.get(n) else {
            return Ok(None);
        };
        let mut target = match &link.target {
            Some(place) => self.link_place(place)?,
            None => json!({}),
        };
        target["state"] = json!(match link.state {
            LinkState::Folder => "folder",
            LinkState::File => "file",
            LinkState::Missing => "missing",
            LinkState::NotRead => "not_read",
            LinkState::Outside => "outside",
            LinkState::Circle => "circle",
            LinkState::Unknown => "unknown",
        });
        if let Some((bytes, complete)) = link.bytes {
            target["bytes"] = json!(bytes.map(|bytes| bytes.to_string()));
            target["complete"] = json!(complete);
        }
        let mut line = self.link_place(&link.link)?;
        line["target"] = target;
        Ok(Some(line))
    }

    fn link_place(&mut self, place: &LinkPlace) -> Result<Value, String> {
        let mut out = json!({"reference":self.remember(&place.node_id)?, "name":place.name});
        if let Some(path) = &place.path {
            out["path"] = json!(path);
        }
        Ok(out)
    }
}
