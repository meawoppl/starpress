//! The settings the vendor software stored in the controller.
//!
//! Coordinates and pulses here assume one lens and one laser setup. Checking the stored
//! profile catches a lens change made with the vendor software.

use crate::link::Link;
use crate::{require, Fault};
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

const MAGIC: u32 = 0x1234_5678;
const WAIT: Duration = Duration::from_millis(800);

fn region(link: &mut Link, tag: &mut u8, start: u16, len: u16) -> Result<Vec<u8>, Fault> {
    let mut ask = [0; 12];
    ask[..2].copy_from_slice(&[0xaa, 0xd1]);
    ask[4..6].copy_from_slice(&start.to_be_bytes());
    ask[6..8].copy_from_slice(&(len - 1).to_be_bytes());
    let status = link.command(ask, WAIT)?;
    require(status[2] & 1 == 0, "profile memory busy")?;
    let mut out = Vec::new();
    let mut retries = 0;
    while out.len() < usize::from(len) {
        std::thread::sleep(Duration::from_millis(20));
        *tag = *tag % 255 + 1;
        let mut fetch = [0; 12];
        fetch[..4].copy_from_slice(&[0xaa, 0xd2, 0, *tag]);
        let r = link.command(fetch, WAIT)?;
        let size = usize::from(r[2]);
        if size == 0 && retries < 12 {
            retries += 1;
            continue;
        }
        require(
            size > 0 && size + 4 <= r.len() && out.len() + size <= usize::from(len),
            "damaged profile block",
        )?;
        out.extend_from_slice(&r[4..4 + size]);
    }
    Ok(out)
}

fn read(link: &mut Link) -> Result<Value, Fault> {
    let word = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let mut tag = 10;
    let header = region(link, &mut tag, 32, 32)?;
    let length = word(&header) as u16;
    require(
        word(&header[8..]) == MAGIC && (5..=8128).contains(&word(&header)),
        "no stored profile",
    )?;
    let mut data = region(link, &mut tag, 64, length.min(4096))?;
    if length > 4096 {
        data.extend(region(link, &mut tag, 4160, length - 4096)?);
    }
    let size = u64::from(word(&data));
    require(size <= 2_000_000, "stored profile too large")?;
    let mut text = Vec::new();
    flate2::read::ZlibDecoder::new(&data[4..])
        .take(size + 1)
        .read_to_end(&mut text)
        .map_err(|e| Fault::Check(format!("stored profile: {e}")))?;
    require(text.len() as u64 == size, "stored profile incomplete")?;
    serde_json::from_slice(&text).map_err(|e| Fault::Check(format!("stored profile: {e}")))
}

fn verify(p: &Value) -> Result<(), Fault> {
    let same = |v: &Value, want: &Value| match (v.as_f64(), want.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => v == want,
    };
    let lens = json!({
        "galvoSize": 90, "workSizeW": 70, "workSizeH": 70, "nResolution": 65535,
        "nMdR": 32768, "bXYFlip": true, "bXInvert": false, "bYInvert": false,
        "rotateAngle": 0, "offsetX": 0, "offsetY": 0, "IsRadioDoor": true,
    });
    let galvo = &p["r_Galvo"];
    for (key, want) in lens.as_object().into_iter().flatten() {
        require(
            same(&galvo[key], want),
            format!("the machine's lens setting {key} changed"),
        )?;
    }
    let off = |v: &Value| v == &json!(false) || v.as_f64() == Some(0.0);
    require(
        off(&galvo["GalvoBox"]["bUseCorFile"]),
        "the machine now uses a correction file",
    )?;
    let source = &p["r_Laser"];
    let uv = &source["uvPar"];
    let expected_off = [
        "pwmPulseInverse",
        "leakType",
        "fpsEnable",
        "daEnable",
        "powerEnable",
        "moOnTime",
        "moOffTime",
    ];
    require(
        same(&source["Street"], &json!(4))
            && uv["pwmEnable"] == json!(true)
            && expected_off.iter().all(|k| off(&uv[k])),
        "the machine's laser settings changed",
    )?;
    let door = &p["ExIo"]["doorGpi"];
    require(
        same(&door["index"], &json!(1))
            && door["bEnable"] == json!(true)
            && door["bLevel"] == json!(true),
        "the machine's door input changed",
    )?;
    let z = &p["ExtMark"]["axisZParExt"];
    let ax = &z["axset"];
    require(
        same(&ax["axisId"], &json!(1))
            && ax["axisEnable"] == json!(true)
            && ax["bRevRot"] == json!(true)
            && same(&ax["pitchPulse"], &json!(3200))
            && same(&ax["screwPitch"], &json!(4))
            && same(&ax["gearRatio"], &json!(1))
            && same(&z["mvMode"], &json!(0)),
        "the machine's Z-axis profile changed",
    )
}

pub fn check(link: &mut Link) -> Result<(), Fault> {
    verify(&read(link)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of this machine's stored profile that matter here.
    fn stored() -> Value {
        json!({
            "r_Galvo": {
                "galvoSize": 90, "workSizeW": 70, "workSizeH": 70, "nResolution": 65535,
                "nMdR": 32768, "bXYFlip": true, "bXInvert": false, "bYInvert": false,
                "rotateAngle": 0, "offsetX": 0, "offsetY": 0, "IsRadioDoor": true,
                "GalvoBox": { "bUseCorFile": false }
            },
            "r_Laser": { "Street": 4, "uvPar": {
                "daEnable": false, "fpsEnable": false, "leakType": 0, "moOffTime": 0,
                "moOnTime": 0, "powerEnable": false, "pwmEnable": true,
                "pwmPulseInverse": false
            } },
            "ExIo": { "doorGpi": { "bEnable": true, "bLevel": true, "index": 1 } },
            "ExtMark": { "axisZParExt": {
                "mvMode": 0,
                "axset": {
                    "axisId": 1, "axisEnable": true, "bRevRot": true,
                    "pitchPulse": 3200, "screwPitch": 4, "gearRatio": 1
                }
            } }
        })
    }

    #[test]
    fn any_changed_or_missing_setting_is_refused() {
        assert_eq!(verify(&stored()), Ok(()));
        for (path, value) in [
            ("/r_Galvo/workSizeW", json!(150)),
            ("/r_Galvo/bXYFlip", json!(false)),
            ("/r_Galvo/GalvoBox/bUseCorFile", json!(true)),
            ("/r_Laser/Street", json!(2)),
            ("/r_Laser/uvPar/powerEnable", Value::Null),
            ("/ExIo/doorGpi/bEnable", json!(false)),
            ("/ExIo/doorGpi/bLevel", Value::Null),
            ("/ExtMark/axisZParExt/axset/pitchPulse", json!(1600)),
            ("/ExtMark/axisZParExt/axset/bRevRot", json!(false)),
        ] {
            let mut p = stored();
            *p.pointer_mut(path).unwrap() = value;
            assert!(verify(&p).is_err(), "{path}");
        }
    }
}
