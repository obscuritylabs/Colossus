const MAX_LABEL_CHARACTERS = 320;

/** Group released child rows under their cell, preserving rows from partial histories. */
export function groupCellCalls<T>(
  rows: readonly T[],
  id: (row: T) => string,
  parent: (row: T) => string | undefined,
): { row: T; children: T[] }[] {
  const roots = new Set(rows.filter((row) => !parent(row)).map(id));
  const children = new Map<string, T[]>();
  for (const row of rows) {
    const cell = parent(row);
    if (cell && roots.has(cell)) {
      const group = children.get(cell) ?? [];
      group.push(row);
      children.set(cell, group);
    }
  }
  return rows.flatMap((row) => {
    const cell = parent(row);
    return cell && roots.has(cell)
      ? []
      : [{ row, children: children.get(id(row)) ?? [] }];
  });
}
const LEGACY_SUMMARY =
  /^(?:validated tool call requested|tool (?:execution )?(?:requested|started|completed|cancelled|failed|was cancelled)(?: before start)?(?: at turn \d+)?)[.!]?$/iu;

function singleLine(value: string | null | undefined, limit: number): string {
  const clean = (value ?? "")
    .replace(/[\p{Cc}\p{Cf}]/gu, " ")
    .replace(/\s+/gu, " ")
    .trim();
  const characters = Array.from(clean);
  return characters.length > limit
    ? `${characters.slice(0, limit - 1).join("")}…`
    : clean;
}

/** Display the runtime's released summary without interpreting tool input or output. */
export function toolActivityLabel(
  summary: string | null | undefined,
  toolName: string | null | undefined,
): string {
  const label = singleLine(summary, MAX_LABEL_CHARACTERS);
  if (label && !LEGACY_SUMMARY.test(label)) return label;
  const prefix = "Tool activity · ";
  const identity = singleLine(toolName, MAX_LABEL_CHARACTERS - prefix.length);
  return identity ? `${prefix}${identity}` : "Tool activity";
}
