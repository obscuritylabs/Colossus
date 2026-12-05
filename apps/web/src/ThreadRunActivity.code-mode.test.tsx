// @vitest-environment happy-dom
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { ReleasedRunActivity } from "@colossus/ui/conversation";

it("keeps each released child under its own expandable cell, including after a partial history", () => {
  const step = (
    sequence: number,
    call_id: string,
    tool_name: string,
    parent_call_id?: string,
  ) => ({
    run_id: "one-run",
    sequence,
    created_at: "2026-10-01T12:00:00Z",
    update: {
      tool_activity: {
        call_id,
        tool_name,
        state: parent_call_id ? "outcome_unknown" : "completed",
        summary: call_id,
        ...(parent_call_id ? { parent_call_id, child_ordinal: 1 } : {}),
      },
    },
  });
  const root = document.createElement("div");
  root.innerHTML = renderToStaticMarkup(
    <ReleasedRunActivity
      status="completed"
      label="Run activity"
      toolInterface="code_only"
      updates={[
        step(1, "cell-a", "code.exec"),
        step(2, "cell-b", "code.exec"),
        step(3, "read-a", "filesystem.read", "cell-a"),
        step(4, "read-b", "filesystem.read", "cell-b"),
        step(5, "earlier-page", "filesystem.read", "missing-cell"),
      ]}
    />,
  );
  const rows = [...root.querySelectorAll("details.shared-activity-tool")];
  const cells = rows.filter((row) =>
    row.querySelector(":scope > summary")?.textContent?.includes("cell-"),
  );
  expect(cells).toHaveLength(2);
  expect(
    cells[0]!.querySelector("details[data-state=outcome_unknown] summary")
      ?.textContent,
  ).toContain("read-a");
  expect(cells[0]!.textContent).not.toContain("read-b");
  expect(cells[1]!.querySelector("details")?.textContent).toContain("read-b");
  expect(root.textContent).toContain("earlier-page");
});
