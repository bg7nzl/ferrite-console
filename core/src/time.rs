//! FR-2/FR-4/FR-5/§6: precise clock measurement and explicit manual setting.
//!
//! The wire layouts themselves are ferrite's shared `ferrite_core::link::time` (`TIME_SYNC`, `TIME_SET`,
//! `GpsLocked`); this module only re-exports that codec and adds the Console-side four-timestamp arithmetic.
//! Wire `u64` fields are serialized as decimal strings so JavaScript can keep them exact as `BigInt`; the
//! computed delays and offsets are milliseconds. Decade-scale signed offsets fit JavaScript's safe integer
//! range (2026 epoch milliseconds are about 1.8e12, well below 2^53), so they cross as `f64`/`Number`.

use ferrite_core::link::time::{SetAnswer, SetRequest, SyncAnswer};
use ferrite_core::utc::TICKS_PER_MS;
use serde::{Deserialize, Serialize, Serializer};

pub use ferrite_core::link::time::{
    age_from_wire, age_to_wire, decode_locked_age, in_range, locked_age, ABSOLUTE, CORRECTION, GPS_AGE_MAX,
    GPS_AGE_NONE, MAX_MS, MIN_MS, SET_ANS_LEN, SET_REQ_LEN, SYNC_ANS_LEN,
};

fn u64_string<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

fn opt_u64_string<S: Serializer>(v: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(v) => s.serialize_some(&v.to_string()),
        None => s.serialize_none(),
    }
}

/// A decoded `TIME_SYNC` answer (43 bytes after the status byte).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SyncAnswerView {
    pub clock_valid: bool,
    /// 0 none, 1 GPS-owned, 2 manual/link setting.
    pub source: u8,
    pub protected: bool,
    #[serde(serialize_with = "opt_u64_string")]
    pub gps_age_ms: Option<u64>,
    #[serde(serialize_with = "u64_string")]
    pub t2_tick: u64,
    #[serde(serialize_with = "u64_string")]
    pub t3_tick: u64,
    #[serde(serialize_with = "u64_string")]
    pub utc_t2_ms: u64,
    #[serde(serialize_with = "u64_string")]
    pub utc_t3_ms: u64,
}

impl From<SyncAnswer> for SyncAnswerView {
    fn from(a: SyncAnswer) -> Self {
        SyncAnswerView {
            clock_valid: a.clock_valid,
            source: a.source,
            protected: a.protected,
            gps_age_ms: a.gps_age_ms,
            t2_tick: a.t2_tick,
            t3_tick: a.t3_tick,
            utc_t2_ms: a.utc_t2_ms,
            utc_t3_ms: a.utc_t3_ms,
        }
    }
}

/// Decodes `TIME_SYNC`'s answer through the shared codec.
pub fn sync_answer_view(rest: &[u8]) -> Option<SyncAnswerView> {
    SyncAnswer::decode(rest).map(SyncAnswerView::from)
}

/// A decoded `TIME_SET` success answer (17 bytes after the status byte).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SetAnswerView {
    #[serde(serialize_with = "u64_string")]
    pub utc_ms: u64,
    pub source: u8,
    #[serde(serialize_with = "opt_u64_string")]
    pub gps_age_ms: Option<u64>,
}

impl From<SetAnswer> for SetAnswerView {
    fn from(a: SetAnswer) -> Self {
        SetAnswerView { utc_ms: a.utc_ms, source: a.source, gps_age_ms: a.gps_age_ms }
    }
}

pub fn set_answer_view(rest: &[u8]) -> Option<SetAnswerView> {
    SetAnswer::decode(rest).map(SetAnswerView::from)
}

/// `GpsLocked`'s refusal payload (8 bytes: `gps_age_ms`, saturating sentinel for none).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LockedAgeView {
    #[serde(serialize_with = "opt_u64_string")]
    pub gps_age_ms: Option<u64>,
}

pub fn locked_age_view(rest: &[u8]) -> Option<LockedAgeView> {
    decode_locked_age(rest).map(|gps_age_ms| LockedAgeView { gps_age_ms })
}

/// Encodes an explicit `TIME_SET` request via the shared codec.
pub fn encode_set_request(req: SetRequest) -> [u8; SET_REQ_LEN] {
    req.encode()
}

/// One sample as Console sends its timestamps to the core: `t1` and `t4` are `performance.now()` milliseconds
/// (T1 at the last byte's handoff, T4 in the `onData` callback that delivered the answer's delimiter), and
/// `rest` is the 43-byte `TIME_SYNC` answer after the status byte.
#[derive(Clone, Debug, Deserialize)]
pub struct SampleInput {
    pub t1: f64,
    pub t4: f64,
    pub rest: Vec<u8>,
}

/// One measurement run: `performance.timeOrigin`, the samples in send order, and `measured_at`
/// (`performance.now()` when the run finished).
#[derive(Clone, Debug, Deserialize)]
pub struct MeasureInput {
    pub time_origin: f64,
    pub samples: Vec<SampleInput>,
    pub measured_at: f64,
}

/// One decoded sample with its real T1/T4 and computed four-timestamp result.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SampleResult {
    pub clock_valid: bool,
    pub source: u8,
    pub protected: bool,
    #[serde(serialize_with = "opt_u64_string")]
    pub gps_age_ms: Option<u64>,
    #[serde(serialize_with = "u64_string")]
    pub t2_tick: u64,
    #[serde(serialize_with = "u64_string")]
    pub t3_tick: u64,
    #[serde(serialize_with = "u64_string")]
    pub utc_t2_ms: u64,
    #[serde(serialize_with = "u64_string")]
    pub utc_t3_ms: u64,
    /// T1 as epoch milliseconds (`time_origin + performance.now()` at the last byte's handoff).
    pub t1_ms: f64,
    /// T4 as epoch milliseconds (`time_origin + performance.now()` in the answer's `onData` callback).
    pub t4_ms: f64,
    /// `(T4 - T1) - (T3 - T2)`, with the radio's 2000 Hz ticks converted to milliseconds.
    pub delay_ms: f64,
    /// `((UTC(T2) - epochT1) + (UTC(T3) - epochT4)) / 2`; None when `clock_valid` is false.
    pub offset_ms: Option<f64>,
}

/// The result of one read-only measurement run (five samples by default), picking the sample with the
/// smallest `delay_ms` and reporting at least half that delay as its uncertainty.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Measurement {
    pub clock_valid: bool,
    pub source: u8,
    pub protected: bool,
    #[serde(serialize_with = "opt_u64_string")]
    pub gps_age_ms: Option<u64>,
    pub offset_ms: Option<f64>,
    pub delay_ms: f64,
    /// Link measurement uncertainty, at least `delay_ms / 2`.
    pub uncertainty_ms: f64,
    /// When the run finished, as epoch milliseconds.
    pub measured_at_ms: f64,
    /// Index into `samples` of the smallest-delay sample.
    pub selected: usize,
    pub samples: Vec<SampleResult>,
}

/// Error reason for a malformed measurement input or an unrepresentable setting.
pub type TimeError = &'static str;

/// Computes every sample's delay/offset and returns the smallest-delay sample's fields. A sample with
/// `clock_valid = false` still has a delay (from ticks and T1/T4) but never an offset.
pub fn measure(input: &MeasureInput) -> Result<Measurement, TimeError> {
    if input.samples.is_empty() {
        return Err("no TIME_SYNC samples");
    }
    if !input.time_origin.is_finite() || !input.measured_at.is_finite() {
        return Err("time values must be finite");
    }
    let mut samples = Vec::with_capacity(input.samples.len());
    for s in &input.samples {
        if !s.t1.is_finite() || !s.t4.is_finite() {
            return Err("T1/T4 must be finite");
        }
        let answer = SyncAnswer::decode(&s.rest).ok_or("malformed TIME_SYNC answer")?;
        let radio_ticks = answer.t3_tick.wrapping_sub(answer.t2_tick) as i64;
        let radio_ms = radio_ticks as f64 / TICKS_PER_MS as f64;
        let delay_ms = (s.t4 - s.t1) - radio_ms;
        // A physical round trip cannot be negative; never clamp it to zero or let it win min-delay.
        if delay_ms < 0.0 {
            return Err("negative measurement delay");
        }
        let epoch_t1 = input.time_origin + s.t1;
        let epoch_t4 = input.time_origin + s.t4;
        let offset_ms = if answer.clock_valid {
            let t2 = answer.utc_t2_ms as f64;
            let t3 = answer.utc_t3_ms as f64;
            Some(((t2 - epoch_t1) + (t3 - epoch_t4)) / 2.0)
        } else {
            None
        };
        samples.push(SampleResult {
            clock_valid: answer.clock_valid,
            source: answer.source,
            protected: answer.protected,
            gps_age_ms: answer.gps_age_ms,
            t2_tick: answer.t2_tick,
            t3_tick: answer.t3_tick,
            utc_t2_ms: answer.utc_t2_ms,
            utc_t3_ms: answer.utc_t3_ms,
            t1_ms: epoch_t1,
            t4_ms: epoch_t4,
            delay_ms,
            offset_ms,
        });
    }
    let mut selected = 0;
    for (i, s) in samples.iter().enumerate().skip(1) {
        if s.delay_ms < samples[selected].delay_ms {
            selected = i;
        }
    }
    let best = &samples[selected];
    Ok(Measurement {
        clock_valid: best.clock_valid,
        source: best.source,
        protected: best.protected,
        gps_age_ms: best.gps_age_ms,
        offset_ms: best.offset_ms,
        delay_ms: best.delay_ms,
        uncertainty_ms: best.delay_ms / 2.0,
        measured_at_ms: input.time_origin + input.measured_at,
        selected,
        samples,
    })
}

/// The explicit manual setting request (FR-4/§6.3):
/// - a valid radio clock: the signed correction `-offset_ms` (rounded to whole milliseconds);
/// - an unset radio clock: the absolute target at the computer's current epoch plus half the measured
///   round trip (`delay_ms / 2`), so the target lands at the radio's receive tick T2.
pub fn set_request(
    clock_valid: bool,
    offset_ms: Option<f64>,
    delay_ms: f64,
    now_epoch_ms: f64,
) -> Result<SetRequest, TimeError> {
    if !delay_ms.is_finite() || !now_epoch_ms.is_finite() {
        return Err("time values must be finite");
    }
    if clock_valid {
        let offset = offset_ms.ok_or("a valid clock needs a measured offset")?;
        if !offset.is_finite() {
            return Err("measured offset isn't finite");
        }
        let correction = (-offset).round();
        // i64::MAX is not representable as f64; the exclusive upper bound is 2^63.
        if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&correction) {
            return Err("correction is out of range");
        }
        Ok(SetRequest::Correction(correction as i64))
    } else {
        let target = (now_epoch_ms + delay_ms / 2.0).round();
        if !target.is_finite() || target < 0.0 || target >= 18_446_744_073_709_551_616.0 {
            return Err("manual target is out of range");
        }
        Ok(SetRequest::Absolute(target as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::link::Status;

    #[allow(clippy::too_many_arguments)]
    fn answer(
        clock_valid: bool,
        source: u8,
        protected: bool,
        gps_age_ms: Option<u64>,
        t2_tick: u64,
        t3_tick: u64,
        utc_t2_ms: u64,
        utc_t3_ms: u64,
    ) -> SyncAnswer {
        SyncAnswer { clock_valid, source, protected, gps_age_ms, t2_tick, t3_tick, utc_t2_ms, utc_t3_ms }
    }

    fn sample(t1: f64, t4: f64, a: SyncAnswer) -> SampleInput {
        SampleInput { t1, t4, rest: a.encode().to_vec() }
    }

    /// FR-2: known four-timestamp vectors: positive, negative and decade-scale offsets, delay with 2000 Hz
    /// radio ticks, and the `timeOrigin + performance.now()` epoch conversion.
    #[test]
    fn measure_known_vectors_positive_negative_and_decades() {
        let origin = 1_700_000_000_000.0;
        for (offset, delay_plan) in [(2_500.0, 40.0), (-123_456.0, 30.0), (-1_577_836_800_000.0, 25.0)] {
            let t1 = 1000.0;
            let t4 = t1 + delay_plan;
            // T3 - T2 = 20 ticks = 10 ms of radio processing.
            let epoch_t1 = origin + t1;
            let epoch_t4 = origin + t4;
            let a = answer(
                true,
                1,
                true,
                Some(1_234),
                400_000,
                400_020,
                (epoch_t1 + offset) as u64,
                (epoch_t4 + offset) as u64,
            );
            let m = measure(&MeasureInput { time_origin: origin, samples: vec![sample(t1, t4, a)], measured_at: 2000.0 }).unwrap();
            assert_eq!(m.samples.len(), 1);
            assert_eq!((m.selected, m.clock_valid, m.source, m.protected, m.gps_age_ms), (0, true, 1, true, Some(1_234)));
            assert!((m.delay_ms - (delay_plan - 10.0)).abs() < 1e-9, "delay {offset}: {}", m.delay_ms);
            assert!((m.uncertainty_ms - (delay_plan - 10.0) / 2.0).abs() < 1e-9);
            assert!((m.offset_ms.unwrap() - offset).abs() < 0.01, "offset {offset}: {:?}", m.offset_ms);
            assert_eq!(m.samples[0].t1_ms, origin + t1);
            assert_eq!(m.samples[0].t4_ms, origin + t4);
            assert_eq!(m.measured_at_ms, origin + 2000.0);
        }
    }

    /// FR-2: five samples select the smallest delay; every sample keeps its own T1/T4 and offset.
    #[test]
    fn measure_selects_the_smallest_delay_sample() {
        let origin = 1_800_000_000_000.0;
        let t1s = [100.0, 200.0, 300.0, 400.0, 500.0];
        let delays = [30.0, 20.0, 8.0, 14.0, 25.0];
        let offsets = [10.0, -20.0, 333.0, 44.0, -55.0];
        let mut samples = Vec::new();
        for i in 0..5 {
            let t1 = t1s[i];
            let t4 = t1 + delays[i] + 5.0; // 10 ticks = 5 ms radio processing
            let a = answer(
                true,
                (i % 3) as u8,
                i == 2,
                Some(i as u64 + 1),
                10_000 + i as u64 * 100,
                10_010 + i as u64 * 100,
                ((origin + t1) + offsets[i]) as u64,
                ((origin + t4) + offsets[i]) as u64,
            );
            samples.push(sample(t1, t4, a));
        }
        let m = measure(&MeasureInput { time_origin: origin, samples, measured_at: 900.0 }).unwrap();
        assert_eq!((m.samples.len(), m.selected), (5, 2), "smallest delay is the third sample");
        assert_eq!((m.delay_ms, m.uncertainty_ms), (8.0, 4.0));
        assert!((m.offset_ms.unwrap() - 333.0).abs() < 0.01);
        assert_eq!((m.source, m.protected, m.gps_age_ms), (2, true, Some(3)));
        assert_eq!(m.samples[0].delay_ms, 30.0);
        assert_eq!(m.samples[1].delay_ms, 20.0);
        assert_eq!(m.samples[4].delay_ms, 25.0);
        assert!((m.samples[1].offset_ms.unwrap() + 20.0).abs() < 0.01);
    }

    /// FR-8: an unset clock (clock_valid = false) gives no offset, but its delay is still measured.
    #[test]
    fn invalid_clock_has_delay_but_no_offset() {
        let origin = 1_793_000_000_000.0;
        let a = answer(false, 0, false, None, 400_000, 400_020, 0, 0);
        let m = measure(&MeasureInput { time_origin: origin, samples: vec![sample(10.0, 60.0, a)], measured_at: 100.0 }).unwrap();
        assert!(!m.clock_valid);
        assert_eq!(m.offset_ms, None);
        assert_eq!(m.samples[0].offset_ms, None);
        assert_eq!(m.samples[0].delay_ms, 40.0, "50 ms RTT minus 10 ms radio processing");
        assert_eq!(m.uncertainty_ms, 20.0);
        assert_eq!((m.source, m.protected, m.gps_age_ms), (0, false, None));
    }

    /// FR-2/§6: u64 ticks are subtracted before conversion (no 32-bit wrap or f64 tick loss); the delta is
    /// converted at 2000 ticks per millisecond, including across a u64 wrap.
    #[test]
    fn u64_ticks_convert_before_epoch_math() {
        let origin = 1_700_000_000_000.0;
        let high = (1u64 << 60) + 1_000;
        let a = answer(true, 2, false, Some(9), high, high + 7, (origin + 10.0) as u64, (origin + 20.0) as u64);
        let m = measure(&MeasureInput { time_origin: origin, samples: vec![sample(10.0, 20.0, a)], measured_at: 0.0 }).unwrap();
        assert_eq!(m.samples[0].t2_tick, high);
        assert_eq!(m.samples[0].t3_tick, high + 7);
        assert_eq!(m.delay_ms, 10.0 - 3.5);
        // Across a u64 wrap: (MAX - 4) -> 6 is 11 ticks = 5.5 ms.
        let wrapped = answer(false, 0, false, None, u64::MAX - 4, 6, 0, 0);
        let m = measure(&MeasureInput { time_origin: origin, samples: vec![sample(100.0, 106.0, wrapped)], measured_at: 0.0 }).unwrap();
        assert_eq!(m.delay_ms, 6.0 - 5.5);
        // A 2026 epoch stays exact as a Number-scale value; it was never a u32 millisecond count.
        assert_eq!(m.samples[0].t1_ms, origin + 100.0);
        assert!(m.samples[0].t1_ms > u32::MAX as f64);
    }

    /// FR-4: valid clock uses Correction(-offset) (sign included); unset uses Absolute(now + delay/2).
    #[test]
    fn manual_set_plan_sign_and_half_rtt() {
        let now = 1_700_000_000_000.0;
        assert_eq!(set_request(true, Some(12.6), 40.0, now).unwrap(), SetRequest::Correction(-13));
        assert_eq!(set_request(true, Some(-12.6), 40.0, now).unwrap(), SetRequest::Correction(13));
        assert_eq!(set_request(true, Some(0.0), 40.0, now).unwrap(), SetRequest::Correction(0));
        // 50 years: a signed correction still well inside i64 and JavaScript's safe Number range.
        let decades = -1_577_836_800_000.0;
        assert_eq!(set_request(true, Some(decades), 30.0, now).unwrap(), SetRequest::Correction(1_577_836_800_000));
        // Half the RTT, not the whole RTT: 80 ms delay adds 40 ms.
        assert_eq!(set_request(false, None, 80.0, now).unwrap(), SetRequest::Absolute(1_700_000_000_040));
        assert_eq!(set_request(false, Some(999.0), 21.0, now).unwrap(), SetRequest::Absolute(1_700_000_000_011));
        assert!(set_request(true, None, 20.0, now).is_err());
        assert!(set_request(false, None, f64::NAN, now).is_err());
    }

    /// The Console codec delegates to ferrite's shared layout (message IDs, caps and `GpsLocked` included).
    #[test]
    fn protocol_codec_is_the_shared_layout() {
        use ferrite_core::link::{caps, msg};
        assert_eq!((msg::TIME_SYNC, msg::TIME_SET, caps::TIME_SYNC, Status::GpsLocked as u8), (0x67, 0x68, 32, 11));
        let a = answer(true, 1, true, Some(1_234), 0x0102_0304_0506_0708, 0x1112_1314_1516_1718, 1_793_542_123_456, 1_793_542_123_789);
        let b = a.encode();
        assert_eq!(b.len(), SYNC_ANS_LEN);
        assert_eq!(SyncAnswer::decode(&b), Some(a));
        let v = sync_answer_view(&b).unwrap();
        assert_eq!((v.clock_valid, v.source, v.protected, v.gps_age_ms), (true, 1, true, Some(1_234)));
        assert_eq!((v.t2_tick, v.t3_tick), (0x0102_0304_0506_0708, 0x1112_1314_1516_1718));
        assert_eq!((v.utc_t2_ms, v.utc_t3_ms), (1_793_542_123_456, 1_793_542_123_789));
        assert!(sync_answer_view(&b[..42]).is_none());
        let none = answer(false, 0, false, None, 1, 2, 0, 0);
        let v = sync_answer_view(&none.encode()).unwrap();
        assert_eq!((v.clock_valid, v.gps_age_ms), (false, None));
        let req = SetRequest::Correction(-5);
        let r = encode_set_request(req);
        assert_eq!(&r[..], &[1, 0xFB, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(SetRequest::decode(&r), Some(req));
        let set = SetAnswer { utc_ms: 1_793_542_123_456, source: 2, gps_age_ms: Some(6_001) };
        let v = set_answer_view(&set.encode()).unwrap();
        assert_eq!((v.utc_ms, v.source, v.gps_age_ms), (1_793_542_123_456, 2, Some(6_001)));
        assert!(set_answer_view(&set.encode()[..16]).is_none());
        assert_eq!(locked_age_view(&locked_age(Some(4_999))), Some(LockedAgeView { gps_age_ms: Some(4_999) }));
        assert_eq!(locked_age_view(&locked_age(None)), Some(LockedAgeView { gps_age_ms: None }));
        assert_eq!(locked_age_view(&[0; 7]), None);
        // Setting requests still reject bad shapes/modes through the same decoder.
        assert_eq!(SetRequest::decode(&[2, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert!(in_range(MIN_MS) && in_range(MAX_MS - 1));
        assert!(!in_range(0) && !in_range(MAX_MS));
        assert_eq!(GPS_AGE_MAX, u64::MAX - 1);
    }

    /// A negative physical round-trip delay is an invalid sample: reject the run instead of clamping to zero
    /// or letting it win the min-delay selection; an exact 0 ms delay stays valid.
    #[test]
    fn measure_rejects_negative_delay() {
        let origin = 1_700_000_000_000.0;
        let ticks = 400_000u64; // T3 - T2 = 20 ticks = 10 ms of radio processing
        let negative = answer(true, 1, false, Some(10), ticks, ticks + 20, (origin + 100.0) as u64, (origin + 109.0) as u64);
        let err = measure(&MeasureInput { time_origin: origin, samples: vec![sample(100.0, 109.0, negative)], measured_at: 0.0 })
            .expect_err("9 ms RTT minus 10 ms radio processing is a negative delay");
        assert_eq!(err, "negative measurement delay");

        // Even in a multi-sample run, a negative-delay sample invalidates the run (it must never be selected).
        let good = answer(true, 1, false, Some(10), ticks, ticks + 20, (origin + 100.0) as u64, (origin + 130.0) as u64);
        assert!(measure(&MeasureInput {
            time_origin: origin,
            samples: vec![sample(100.0, 130.0, good), sample(200.0, 209.0, negative)],
            measured_at: 0.0,
        })
        .is_err());

        // Exactly 0 ms delay (10 ms RTT minus 10 ms radio processing) remains a valid measurement.
        let zero = answer(true, 1, false, Some(10), ticks, ticks + 20, (origin + 300.0) as u64, (origin + 310.0) as u64);
        let m = measure(&MeasureInput { time_origin: origin, samples: vec![sample(300.0, 310.0, zero)], measured_at: 0.0 }).unwrap();
        assert_eq!((m.delay_ms, m.uncertainty_ms, m.selected), (0.0, 0.0, 0));
        assert_eq!(m.offset_ms, Some(0.0));
    }

    /// A malformed TIME_SYNC answer or non-finite timestamp fails the run rather than borrowing a stale tick.
    #[test]
    fn measure_rejects_malformed_input() {
        let origin = 1_700_000_000_000.0;
        let bad = SampleInput { t1: 1.0, t4: 2.0, rest: vec![0; 42] };
        assert!(measure(&MeasureInput { time_origin: origin, samples: vec![bad], measured_at: 0.0 }).is_err());
        let a = answer(false, 0, false, None, 1, 2, 0, 0);
        let s = SampleInput { t1: f64::NAN, t4: 2.0, rest: a.encode().to_vec() };
        assert!(measure(&MeasureInput { time_origin: origin, samples: vec![s], measured_at: 0.0 }).is_err());
        assert!(measure(&MeasureInput { time_origin: origin, samples: vec![], measured_at: 0.0 }).is_err());
    }
}
