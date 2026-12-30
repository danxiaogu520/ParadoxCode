import * as path from 'path';
import * as fs from 'fs';
import { probeFile, buildBitmapFontIndex } from './sprites';
import { EVENT_OPTION_FONT, EVENT_TITLE_FONT } from './fonts';

/** Steam app id of Europa Universalis IV (workshop content root). */
const EU4_APP_ID = '236850';
/** Steam installation directory name of Europa Universalis IV. */
const EU4_INSTALL_DIR = 'Europa Universalis IV';

// --- Steam / workshop discovery ----------------------------------------------

/**
 * Standard Steam roots plus every library listed in `libraryfolders.vdf`.
 * Returned paths are library roots (directories containing `steamapps`).
 */
export function findSteamLibraries(): string[] {
    const libraries: string[] = [];
    const home = process.env.USERPROFILE ?? process.env.HOME ?? '';
    const candidates = [
        process.env['ProgramFiles(x86)'] ? path.join(process.env['ProgramFiles(x86)']!, 'Steam') : undefined,
        process.env.ProgramFiles ? path.join(process.env.ProgramFiles, 'Steam') : undefined,
        home ? path.join(home, 'Steam') : undefined,
    ].filter((candidate): candidate is string => candidate !== undefined);
    for (const root of candidates) {
        if (!libraries.includes(root)) {
            libraries.push(root);
        }
        try {
            const vdf = fs.readFileSync(path.join(root, 'steamapps', 'libraryfolders.vdf'), 'latin1');
            for (const [_, entry] of vdf.matchAll(/"path"\s+"([^"]+)"/g)) {
                const library = entry.replaceAll('\\\\', '\\');
                if (!libraries.includes(library)) {
                    libraries.push(library);
                }
            }
        } catch {
            // No vdf (or unreadable): the root itself is the only candidate.
        }
    }
    return libraries;
}

let cachedGameDirectory: string | undefined;
let cachedGameDirectoryProbed = false;

/**
 * Locates the local EU4 installation: an explicitly configured directory
 * wins; otherwise the standard Steam libraries are probed once per session.
 */
export function findGameDirectory(configured?: string): string | undefined {
    if (configured && configured.trim() !== '') {
        try {
            return fs.statSync(configured).isDirectory() ? configured : undefined;
        } catch {
            return undefined;
        }
    }
    if (cachedGameDirectoryProbed) {
        return cachedGameDirectory;
    }
    cachedGameDirectoryProbed = true;
    for (const library of findSteamLibraries()) {
        const gameDir = path.join(library, 'steamapps', 'common', EU4_INSTALL_DIR);
        try {
            if (fs.statSync(gameDir).isDirectory()) {
                cachedGameDirectory = gameDir;
                return gameDir;
            }
        } catch {
            // Not in this library; keep probing.
        }
    }
    return undefined;
}

/**
 * Locates a Chinese localisation mod carrying the `zh-hans-16` bitmap font,
 * the font `vic_18` is remapped to in game by the 1.37 Chinese language mods.
 * An explicitly configured mod directory wins; otherwise the workshop
 * content of the Steam library holding the game is scanned (Steam installs
 * workshop content into the game's library), newest match first.
 */
export function findChineseFontMod(gameDirectory: string | undefined, configured?: string): string | undefined {
    const hasFont = (root: string): boolean => {
        try {
            return fs.statSync(path.join(root, 'gfx', 'fonts', 'zh-hans-16.fnt')).isFile();
        } catch {
            return false;
        }
    };
    const hasCustomBitmapFont = (root: string): boolean => {
        const core = probeFile(root, 'interface/core.gfx');
        if (!core) {
            return false;
        }
        try {
            const entries = buildBitmapFontIndex([fs.readFileSync(core, 'latin1')]);
            for (const name of [EVENT_OPTION_FONT, EVENT_TITLE_FONT]) {
                const entry = entries.get(name);
                if (entry && probeFile(root, `${entry.path}.fnt`)) {
                    return true;
                }
            }
        } catch {
            // Unreadable core.gfx: ignore.
        }
        return false;
    };
    if (configured && configured.trim() !== '') {
        return hasFont(configured) || hasCustomBitmapFont(configured) ? configured : undefined;
    }
    const workshopRoots: string[] = [];
    for (const library of findSteamLibraries()) {
        workshopRoots.push(path.join(library, 'steamapps', 'workshop', 'content', EU4_APP_ID));
    }
    if (gameDirectory) {
        // <library>/steamapps/common/Europa Universalis IV -> workshop/content/<appid>
        const steamapps = path.resolve(gameDirectory, '..', '..');
        workshopRoots.unshift(path.join(steamapps, 'workshop', 'content', EU4_APP_ID));
    }
    const matches: { directory: string; modified: number }[] = [];
    const seen = new Set<string>();
    for (const root of workshopRoots) {
        if (seen.has(root)) {
            continue;
        }
        seen.add(root);
        let entries: fs.Dirent[];
        try {
            entries = fs.readdirSync(root, { withFileTypes: true });
        } catch {
            continue; // No workshop content for EU4 in this library.
        }
        for (const entry of entries) {
            if (entry.isDirectory() && hasFont(path.join(root, entry.name))) {
                try {
                    const modified = fs.statSync(path.join(root, entry.name)).mtimeMs;
                    matches.push({ directory: path.join(root, entry.name), modified });
                } catch {
                    // Unreadable metadata: still a candidate, oldest priority.
                    matches.push({ directory: path.join(root, entry.name), modified: 0 });
                }
            }
        }
    }
    matches.sort((a, b) => b.modified - a.modified);
    return matches[0]?.directory;
}
