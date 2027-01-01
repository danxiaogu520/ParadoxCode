/** The server supplies the canonical paths, priority and bound descriptor masks. */
export interface WorkspaceFileRoot {
    id: number;
    kind: 'vanilla' | 'dependency' | 'project';
    path: string;
    order: number;
    writable: boolean;
    source: 'live' | 'cache';
    name?: string;
    replacePaths: string[];
}

export interface WorkspaceReady {
    revision: number;
    sourceFiles: number;
    roots: WorkspaceFileRoot[];
    vanillaReady: boolean;
    scanIssues: number;
    skippedEntries: number;
    projectScanned: boolean;
}

export interface ScanIssue {
    path: string;
    reason: string;
    detail: string;
}

export interface WorkspaceSummary {
    revision: number;
    roots: WorkspaceFileRoot[];
    filesByRoot: Record<string, number>;
    fileCounts: { total: number; script: number; localisation: number };
    language: string;
    maxWorkers: number;
    scan: {
        excludedFiles: number;
        skippedEntries: number;
        issues: number;
        omittedIssues: number;
        omittedExclusions: number;
        details: ScanIssue[];
        excludedEntries: ScanIssue[];
    };
}

export function inPriorityOrder(roots: readonly WorkspaceFileRoot[]): WorkspaceFileRoot[] {
    return [...roots].sort((a, b) => b.order - a.order);
}

/** A descriptor hides files only in layers below it, including otherwise unique filenames. */
export function assetLayers(roots: readonly WorkspaceFileRoot[]) {
    const mods: string[] = [];
    const masks = new Map<string, readonly string[]>();
    let prefixes: string[] = [];
    let game: string | undefined;
    for (const root of inPriorityOrder(roots)) {
        if (root.kind === 'vanilla') game = root.path;
        else mods.push(root.path);
        masks.set(root.path, prefixes);
        if (root.replacePaths.length) prefixes = prefixes.concat(root.replacePaths);
    }
    return { game, mods, masks };
}
