//! Fan curves of AMD cards with Overdrive (RDNA3/4, `amdgpu`): the card
//! regulates itself along 5 points of hotspot temperature → fan speed in
//! `device/gpu_od/fan_ctrl/fan_curve`. Writing a point is `"<i> <°C> <%>"`,
//! then `"c"` takes them over, `"r"` goes back to the card's own curve.
//!
//! ```text
//! OD_FAN_CURVE:
//! 0: 30C 25%
//! …
//! OD_RANGE:
//! FAN_CURVE(hotspot temp): 25C 100C
//! FAN_CURVE(fan speed): 15% 100%
//! ```

pub const POINTS: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct OdCurve {
    pub points: Vec<(u32, u32)>,
    pub temp: (u32, u32),
    pub speed: (u32, u32),
}

fn numbers(text: &str) -> Vec<u32> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect()
}

/// Reads the file as the driver shows it.
pub fn parse(text: &str) -> Option<OdCurve> {
    let mut points = Vec::new();
    let (mut temp, mut speed) = (None, None);
    let mut in_range = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with("OD_RANGE") {
            in_range = true;
            continue;
        }
        if in_range {
            let n = numbers(line.split_once(':')?.1);
            if line.contains("temp") && n.len() >= 2 {
                temp = Some((n[0], n[1]));
            } else if line.contains("speed") && n.len() >= 2 {
                speed = Some((n[0], n[1]));
            }
        } else if let Some((_, rest)) = line.split_once(':')
            && line.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            let n = numbers(rest);
            if n.len() >= 2 {
                points.push((n[0], n[1]));
            }
        }
    }
    Some(OdCurve {
        points,
        temp: temp?,
        speed: speed?,
    })
}

/// Edge case 22: exactly 5 points, rising temperatures, everything inside
/// the ranges the driver reports. Checked before anything is written.
pub fn check(points: &[(u32, u32)], c: &OdCurve) -> Result<(), String> {
    if points.len() != POINTS {
        return Err(format!("the card takes exactly {POINTS} points"));
    }
    if points.windows(2).any(|w| w[1].0 <= w[0].0) {
        return Err("temperatures must rise from point to point".into());
    }
    for (t, s) in points {
        if !(c.temp.0..=c.temp.1).contains(t) {
            return Err(format!("{t} °C is outside {}–{} °C", c.temp.0, c.temp.1));
        }
        if !(c.speed.0..=c.speed.1).contains(s) {
            return Err(format!("{s} % is outside {}–{} %", c.speed.0, c.speed.1));
        }
    }
    Ok(())
}

/// What to write, one command per write.
pub fn commands(points: &[(u32, u32)]) -> Vec<String> {
    let mut out: Vec<String> = points
        .iter()
        .enumerate()
        .map(|(i, (t, s))| format!("{i} {t} {s}"))
        .collect();
    out.push("c".into());
    out
}

/// A fixed speed as a curve: the same value at 5 temperatures spread over
/// the range.
pub fn flat(percent: u32, c: &OdCurve) -> Vec<(u32, u32)> {
    let s = percent.clamp(c.speed.0, c.speed.1);
    let (lo, hi) = c.temp;
    (0..POINTS as u32)
        .map(|i| (lo + (hi - lo) * i / (POINTS as u32 - 1), s))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "OD_FAN_CURVE:\n0: 0C 0%\n1: 0C 0%\n2: 0C 0%\n3: 0C 0%\n4: 0C 0%\nOD_RANGE:\nFAN_CURVE(hotspot temp): 25C 100C\nFAN_CURVE(fan speed): 15% 100%\n";

    #[test]
    fn the_file_of_the_driver_is_read() {
        let c = parse(FILE).unwrap();
        assert_eq!(c.points.len(), 5);
        assert_eq!((c.temp, c.speed), ((25, 100), (15, 100)));
        assert!(
            parse("OD_FAN_CURVE:\n0: 0C 0%\n").is_none(),
            "no ranges, no curve"
        );
    }

    // Edge case 22.
    #[test]
    fn six_points_or_values_outside_the_range_are_refused() {
        let c = parse(FILE).unwrap();
        let good = [(30, 20), (50, 35), (65, 50), (80, 75), (95, 100)];
        assert!(check(&good, &c).is_ok());
        let mut six = good.to_vec();
        six.push((99, 100));
        assert!(check(&six, &c).unwrap_err().contains("exactly 5"));
        let mut hot = good;
        hot[4] = (105, 100);
        assert!(check(&hot, &c).unwrap_err().contains("105"));
        let mut slow = good;
        slow[0] = (30, 5);
        assert!(check(&slow, &c).unwrap_err().contains("5 %"));
        let mut same = good;
        same[1].0 = 30;
        assert!(check(&same, &c).is_err());
    }

    #[test]
    fn points_are_written_one_by_one_then_committed() {
        assert_eq!(commands(&[(30, 20), (50, 35)]), ["0 30 20", "1 50 35", "c"]);
        let c = parse(FILE).unwrap();
        assert_eq!(
            flat(60, &c),
            [(25, 60), (43, 60), (62, 60), (81, 60), (100, 60)]
        );
        assert_eq!(flat(5, &c)[0].1, 15, "never below the card's minimum");
    }
}
