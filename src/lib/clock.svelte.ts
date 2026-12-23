// FR-3/FR-4/§7: the Radio Info Clock block's measurement and explicit-override lifecycle over the Link's
// read-only `measureClock()` and single-shot `setClock()`. Measurements never set `radio.busy` (Live View stays
// unobstructed); each connection starts fresh, old in-flight answers are ignored, and concurrent measurements
// on one session are coalesced.
import { parseTimeLockedAge, type ClockMeasurement, type TimeSetAnswer } from "./core";
import { ClockUnsupportedError, RadioError, type Link } from "./link";
import { CLOCK_REFRESH_MS, gpsLockedRefusalText, updatedRefusal } from "./clock";

type Pending = { session: number; promise: Promise<ClockMeasurement | null> };

class ClockState {
  /** The connection this state belongs to (set from LiveView/App's connection effect). */
  link = $state.raw<Link | null>(null);
  /** Whether the Radio Info popover is open (native popover toggle, including Esc/light dismiss). */
  visible = $state(false);
  measurement = $state.raw<ClockMeasurement | null>(null);
  measuring = $state(false);
  setting = $state(false);
  unsupported = $state(false);
  measureError = $state("");
  setError = $state("");
  refusal = $state("");
  refusalAgeMs = $state<number | null>(null);
  setAnswer = $state.raw<TimeSetAnswer | null>(null);

  private session = 0;
  private pending: Pending | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;

  /** A new connection (or null when disconnected): drop the old session, stop its timer and measure once. */
  onConnection(link: Link | null) {
    if (this.link === link) return;
    this.stopTimer();
    this.session++;
    this.link = link;
    this.pending = null;
    this.measurement = null;
    this.measuring = false;
    this.setting = false;
    this.unsupported = false;
    this.measureError = "";
    this.setError = "";
    this.refusal = "";
    this.refusalAgeMs = null;
    this.setAnswer = null;
    if (link) {
      this.syncTimer();
      void this.measure(link, this.session);
    }
  }

  /** Popover opened/closed (including Esc and light dismiss): measure at once on open, poll only while visible. */
  setVisible(open: boolean) {
    if (this.visible === open) return;
    this.visible = open;
    this.syncTimer();
    if (open && this.link && !this.unsupported) void this.measure(this.link, this.session);
  }

  private stopTimer() {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  private syncTimer() {
    const want = this.visible && this.link !== null && !this.unsupported;
    if (want && this.timer === null) {
      this.timer = setInterval(() => {
        const link = this.link;
        if (link && this.visible && !this.unsupported) void this.measure(link, this.session);
      }, CLOCK_REFRESH_MS);
    } else if (!want) {
      this.stopTimer();
    }
  }

  /** Coalesce duplicate measurements within one connection and ignore answers from an older connection. */
  private measure(link: Link, session: number): Promise<ClockMeasurement | null> {
    if (session !== this.session || this.link !== link) return Promise.resolve(null);
    if (this.pending && this.pending.session === session) return this.pending.promise;
    const promise = this.runMeasure(link, session);
    this.pending = { session, promise };
    return promise;
  }

  private async runMeasure(link: Link, session: number): Promise<ClockMeasurement | null> {
    this.measuring = true;
    this.measureError = "";
    try {
      const m = await link.measureClock();
      if (session !== this.session || this.link !== link) return null;
      this.measurement = m;
      this.unsupported = false;
      this.measureError = "";
      const refusal = updatedRefusal(this.refusal, m.protected, m.gps_age_ms);
      this.refusal = refusal ? refusal.text : "";
      this.refusalAgeMs = refusal ? refusal.ageMs : null;
      return m;
    } catch (e) {
      if (session !== this.session || this.link !== link) return null;
      if (e instanceof ClockUnsupportedError) {
        this.unsupported = true;
        this.measurement = null;
        this.measureError = "";
        this.stopTimer();
      } else {
        this.measureError = `Clock measurement failed: ${(e as Error)?.message ?? String(e)}`;
      }
      return null;
    } finally {
      if (session === this.session) {
        this.measuring = false;
        if (this.pending && this.pending.session === session) this.pending = null;
      }
    }
  }

  /** The Refresh button: one read-only measurement, coalesced with any one already in flight. */
  async refresh() {
    const link = this.link;
    if (!link || this.unsupported) return;
    this.setError = "";
    await this.measure(link, this.session);
  }

  /**
   * "Use computer time": re-measure first, pass that measurement to the Link's single-shot `setClock()` (no
   * retries here either), then immediately re-measure. A final radio refusal is shown, never a success.
   */
  async override() {
    if (this.setting) return;
    const link = this.link;
    if (!link || this.unsupported) return;
    const session = this.session;
    this.setting = true;
    this.setError = "";
    this.refusal = "";
    this.refusalAgeMs = null;
    this.setAnswer = null;
    try {
      const m = await this.measure(link, session);
      if (session !== this.session || this.link !== link) return;
      if (!m) return; // the measurement's own error/unsupported state is shown
      const ans = await link.setClock(m);
      if (session !== this.session || this.link !== link) return;
      this.setAnswer = ans;
      await this.measure(link, session);
    } catch (e) {
      if (session !== this.session || this.link !== link) return;
      if (e instanceof ClockUnsupportedError) {
        this.unsupported = true;
        this.measurement = null;
        this.measureError = "";
        this.stopTimer();
      } else if (e instanceof RadioError) {
        if (e.status === 11) {
          // Shared protocol status: GpsLocked carries the fresh-report age as an 8-byte payload.
          const raw = parseTimeLockedAge(e.rest);
          const age = raw === null || raw === undefined ? null : Number(raw);
          this.refusalAgeMs = age !== null && Number.isFinite(age) ? age : null;
          this.refusal = gpsLockedRefusalText(this.refusalAgeMs);
        } else {
          this.setError = `The radio refused the clock change (${e.message}).`;
        }
      } else {
        this.setError = `Setting the clock failed: ${(e as Error)?.message ?? String(e)}`;
      }
    } finally {
      if (session === this.session) this.setting = false;
    }
  }
}

export const clock = new ClockState();
