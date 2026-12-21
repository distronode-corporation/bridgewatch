// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The Watches view: tree.ts's nodes as TreeItems. A click on a failed job with a log opens
// that log (Open Log); a click on a pipeline or bridge with nothing under it opens it in
// the browser; a node with children expands. The context menu offers Open Log and Open in
// Browser wherever they apply. Expand All opens every node, through the view's own
// `reveal`, which is why the provider knows each node's parent.

import * as vscode from "vscode";

import type { Node } from "./tree";

/** `reveal` expands at most this many levels below the node it is given. */
const REVEAL_DEPTH = 3;

export class WatchesProvider implements vscode.TreeDataProvider<Node> {
  private roots: Node[] = [];
  private parents = new Map<Node, Node>();
  /** Every node of the current tree by its id, which stays the same across snapshots. */
  private byId = new Map<string, Node>();
  private readonly changed = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.changed.event;

  set(roots: Node[]): void {
    this.roots = roots;
    this.parents = new Map();
    this.byId = new Map();
    const walk = (n: Node): void => {
      this.byId.set(n.id, n);
      for (const c of n.children) {
        this.parents.set(c, n);
        walk(c);
      }
    };
    roots.forEach(walk);
    this.changed.fire(undefined);
  }

  getChildren(node?: Node): Node[] {
    return node === undefined ? this.roots : node.children;
  }

  getParent(node: Node): Node | undefined {
    return this.parents.get(node);
  }

  /**
   * Every node with children, opened: `reveal` from each root and from every third level
   * below it, then the first root revealed again so the view ends at the top. A snapshot
   * that lands meanwhile replaces every node, so each is looked up again by its id before
   * it is revealed, and one that is gone is skipped.
   */
  async expandAll(view: Pick<vscode.TreeView<Node>, "reveal">): Promise<void> {
    const starts: string[] = [];
    const walk = (n: Node, depth: number): void => {
      if (n.children.length === 0) return;
      if (depth % REVEAL_DEPTH === 0) starts.push(n.id);
      for (const c of n.children) walk(c, depth + 1);
    };
    for (const r of this.roots) walk(r, 0);
    for (const id of starts) {
      const n = this.byId.get(id);
      if (n !== undefined) await view.reveal(n, { expand: REVEAL_DEPTH, select: false, focus: false });
    }
    if (this.roots.length > 0) await view.reveal(this.roots[0], { select: false, focus: false });
  }

  getTreeItem(node: Node): vscode.TreeItem {
    const state =
      node.children.length === 0
        ? vscode.TreeItemCollapsibleState.None
        : node.expanded
          ? vscode.TreeItemCollapsibleState.Expanded
          : vscode.TreeItemCollapsibleState.Collapsed;
    const item = new vscode.TreeItem(node.label, state);
    item.id = node.id;
    item.description = node.description;
    item.tooltip = node.tooltip;
    item.iconPath = new vscode.ThemeIcon(node.icon.id, node.icon.color === null ? undefined : new vscode.ThemeColor(node.icon.color));
    item.contextValue = node.contextValue;
    if (node.jobUrl !== null) {
      item.command = { command: "bridgewatch.openLog", title: "Open Log", arguments: [node] };
    } else if (node.url !== null && node.children.length === 0) {
      item.command = { command: "bridgewatch.openInBrowser", title: "Open in Browser", arguments: [node] };
    }
    return item;
  }

  dispose(): void {
    this.changed.dispose();
  }
}
