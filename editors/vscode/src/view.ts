// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The Watches view: tree.ts's nodes as TreeItems. A click on a failed job with a log opens
// that log (Open Log); a click on a pipeline or bridge with nothing under it opens it in
// the browser; a node with children expands. The context menu offers Open Log and Open in
// Browser wherever they apply.

import * as vscode from "vscode";

import type { Node } from "./tree";

export class WatchesProvider implements vscode.TreeDataProvider<Node> {
  private roots: Node[] = [];
  private readonly changed = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.changed.event;

  set(roots: Node[]): void {
    this.roots = roots;
    this.changed.fire(undefined);
  }

  getChildren(node?: Node): Node[] {
    return node === undefined ? this.roots : node.children;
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
