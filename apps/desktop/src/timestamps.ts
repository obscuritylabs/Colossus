/**
 * Date.parse resolves the UTC offset and whole milliseconds. Compare the
 * remaining protobuf timestamp digits separately so epoch math stays exact.
 */
export function compareTimestamps(
  left: string,
  right: string,
  invalid: "text" | "epoch" = "text",
): number {
  if (left === right) return 0;
  const leftMs = Date.parse(left);
  const rightMs = Date.parse(right);
  const leftValid = Number.isFinite(leftMs);
  const rightValid = Number.isFinite(rightMs);
  if (invalid === "text" && (!leftValid || !rightValid)) {
    return leftValid === rightValid
      ? left.localeCompare(right)
      : Number(leftValid) - Number(rightValid);
  }
  const milliseconds = (leftValid ? leftMs : 0) - (rightValid ? rightMs : 0);
  if (milliseconds !== 0) return milliseconds;
  return (
    (leftValid ? submillisecondNanos(left) : 0) -
    (rightValid ? submillisecondNanos(right) : 0)
  );
}

function submillisecondNanos(timestamp: string): number {
  const fraction = /\.\d{3}(\d{1,6})(?:z|[+-]\d{2}:\d{2})$/iu.exec(
    timestamp,
  )?.[1];
  return fraction === undefined ? 0 : Number(fraction.padEnd(6, "0"));
}
