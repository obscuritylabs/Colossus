import { describe, expect, it } from "vitest";
import { compareTimestamps } from "./timestamps";

describe("timestamp ordering", () => {
  it("orders malformed legacy records consistently around offset timestamps", () => {
    const invalid = "2026-01-01T09:45:bad";
    const earlier = "2026-01-01T10:00:00+01:00";
    const later = "2026-01-01T09:30:00Z";
    expect(compareTimestamps(invalid, earlier)).toBeLessThan(0);
    expect(compareTimestamps(earlier, later)).toBeLessThan(0);
    expect(compareTimestamps(invalid, later)).toBeLessThan(0);
    expect(compareTimestamps(invalid, "unknown")).toBeLessThan(0);
    expect(compareTimestamps(earlier, "2026-01-01T09:00:00.000000000Z")).toBe(
      0,
    );
  });

  it("treats an invalid presenter timestamp as exactly the Unix epoch", () => {
    expect(compareTimestamps("invalid", "1970-01-01T00:00:00Z", "epoch")).toBe(
      0,
    );
    expect(
      compareTimestamps("invalid", "1970-01-01T00:00:00.000000001Z", "epoch"),
    ).toBeLessThan(0);
    expect(
      compareTimestamps("invalid", "1969-12-31T23:59:59.999999999Z", "epoch"),
    ).toBeGreaterThan(0);
  });
});
