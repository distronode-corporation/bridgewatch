// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import type { Node } from "../src/tree";
import { WatchesProvider } from "../src/view";

function node(id: string, children: Node[] = []): Node {
  return { id, label: id, description: "", tooltip: "", icon: { id: "pass", color: null }, children, expanded: false, url: null, jobUrl: null, job: null, pipeline: null, contextValue: "job" };
}

describe("WatchesProvider", () => {
  it("draws a node with children open or closed as the node says, and one without as a leaf", () => {
    const p = new WatchesProvider();
    const open = { ...node("o", [node("x")]), expanded: true };
    expect([p.getTreeItem(open).collapsibleState, p.getTreeItem(node("c", [node("y")])).collapsibleState, p.getTreeItem(node("l")).collapsibleState]).toEqual([2, 1, 0]);
  });

  it("knows each node's parent, and forgets the last tree's", () => {
    const p = new WatchesProvider();
    const leaf = node("leaf");
    const mid = node("mid", [leaf]);
    const root = node("root", [mid]);
    p.set([root]);
    expect([p.getParent(leaf), p.getParent(mid), p.getParent(root)]).toEqual([mid, root, undefined]);
    p.set([]);
    expect(p.getParent(leaf)).toBeUndefined();
    p.dispose();
  });

  it("expands every node with children from the roots and every third level, then goes back to the top", async () => {
    const p = new WatchesProvider();
    // Six levels deep: reveal opens three below where it starts, so it starts again at level 3.
    const l5 = node("l5", [node("job")]);
    const l4 = node("l4", [l5]);
    const l3 = node("l3", [l4]);
    const l2 = node("l2", [l3, node("leaf2")]);
    const l1 = node("l1", [l2]);
    const a = node("a", [l1]);
    const b = node("b");
    p.set([a, b]);
    const calls: [string, unknown][] = [];
    await p.expandAll({ reveal: (n: Node, o?: unknown) => Promise.resolve(void calls.push([n.id, o])) });
    expect(calls).toEqual([
      ["a", { expand: 3, select: false, focus: false }],
      ["l3", { expand: 3, select: false, focus: false }],
      ["a", { select: false, focus: false }],
    ]);
    calls.length = 0;
    p.set([]);
    await p.expandAll({ reveal: (n: Node, o?: unknown) => Promise.resolve(void calls.push([n.id, o])) });
    expect(calls).toEqual([]);
  });
});
