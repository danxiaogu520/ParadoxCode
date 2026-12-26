import type { WorkspaceConfiguration } from 'vscode';

export function useGameFonts(config: WorkspaceConfiguration): boolean {
    return config.get('preview.gameFonts') === true;
}

/** Shared CSS for event HTML and the mission canvas. Workspace settings
 * supply family names, never CSS or markup for the inline style element. */
export function previewFontFamily(config: WorkspaceConfiguration): string {
    const names = config.get<unknown>('preview.fontFamilies');
    const families: string[] = [];
    if (Array.isArray(names)) {
        for (const name of names) {
            if (typeof name === 'string' && name.trim() && !/["\\<>\x00-\x1f]/.test(name)) {
                families.push(`"${name.trim()}"`);
            }
        }
    }
    return [...families, 'var(--vscode-font-family, sans-serif)'].join(', ');
}
