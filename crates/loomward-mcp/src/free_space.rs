//! `free_space`: how much room was free on a drive over time, as Loomward noted it (LW-159).
use super::{growth, service_error, string, Host};
use loomward_service::SpaceSample;
use serde_json::{json, Map, Value};
use std::time::Instant;

const WEEK: u32 = 7;
const BASIS: &str = "Free space of the whole drive, noted about once an hour while the Loomward app ran, and kept hourly for two weeks, then one a day for half a year. Between two samples nothing is known: the app was closed or the drive away. largest_drops are the samples in a row between which most was lost, out of all samples; points are only some of them. outlook is when the drive will be full if it goes on as in the last weeks since the last clean-up, by all samples of up to 28 days whatever days was asked; null where too little was noted. It is a guess from a few weeks, not a promise. None of this says what took the room: growth does, for a granted folder, and its drive figures show how much of the drive's change that folder is.";

impl Host {
    pub(super) fn free_space(&mut self, args: &Map<String, Value>) -> Result<Value, String> {
        let volume = string(args, "volume", 260)?;
        let days = growth::days(args)?.unwrap_or(WEEK);
        let found = self
            .service()
            .client_free_space(&self.args.principal, volume, days);
        self.last_call = Instant::now();
        self.check_stamp()?;
        let found = found.map_err(service_error)?;
        let (Some(first), Some(last)) = (found.points.first(), found.points.last()) else {
            return Ok(json!({
                "volume":volume, "days":days, "samples":0,
                "reason":"nothing was noted in this time: the Loomward app notes free space about once an hour while it runs",
            }));
        };
        let drops = found.drops.iter().map(
            |drop| json!({"from":drop.from, "to":drop.to, "lost_bytes":drop.bytes.to_string()}),
        );
        Ok(json!({
            "volume":volume, "days":days, "samples":found.samples,
            "earliest":told(first), "newest":told(last), "change_bytes":change(first, last),
            "capacity_bytes":last.capacity.map(|n| n.to_string()),
            "largest_drops":drops.collect::<Vec<_>>(),
            "points":found.points.iter().map(told).collect::<Vec<_>>(), "basis":BASIS,
            "outlook":found.outlook.as_ref().map(|o| json!({
                "text":o.text, "from":o.from, "to":o.to,
                "lost_bytes_per_day":o.lost_per_day.map(|n| n.to_string()),
                "full_in_days":o.full_in_days.map(|(soon, late)| json!({"soonest":soon, "latest":late})),
            })),
        }))
    }
}

fn told(sample: &SpaceSample) -> Value {
    json!({"at":sample.at, "free_bytes":sample.free.to_string()})
}

/// A loss is negative.
fn change(one: &SpaceSample, two: &SpaceSample) -> String {
    (i128::from(two.free) - i128::from(one.free)).to_string()
}

/// The part of `growth` that is about the drive around the root.
pub(super) fn drive(around: &(SpaceSample, SpaceSample)) -> Value {
    let (one, two) = around;
    json!({"earlier":told(one), "newest":told(two), "free_change_bytes":change(one, two)})
}
