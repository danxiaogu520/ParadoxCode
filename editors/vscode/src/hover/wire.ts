import { type Location } from 'vscode-languageserver-protocol';

// --- wire types -------------------------------------------------------------

/** One resolved texture the server hands to the client (no pixels). */
export interface HoverCardAssetWire {
    sprite?: string;
    /** Absolute path on this machine; the client only reads and decodes. */
    path: string;
    logicalPath?: string;
    rootKind: 'project' | 'dependency' | 'vanilla';
    sourceName?: string;
    extensionFallback: boolean;
    /** Entry inside the DLC zip that `path` names; packed members cannot be decoded. */
    archiveMember?: string;
    frames?: number;
}

export interface HoverCardMissionWire {
    id: string;
    icon: string;
    titleKey: string;
    title?: { language?: string; value: string } | null;
    required: string[];
}

export interface HoverCardEventOptionWire {
    nameKey: string;
    name?: { language?: string; value: string } | null;
}

export interface HoverCardEventWire {
    sources?: Record<string, Location>;
    conditionalDesc?: Location;
    id: string;
    picture?: string | null;
    /** Present only when the event declares a scalar `title`; no key is fabricated. */
    titleKey?: string | null;
    title?: { language?: string; value: string } | null;
    descKey?: string | null;
    desc?: { language?: string; value: string } | null;
    options: HoverCardEventOptionWire[];
}

/** Chrome assets shared by both card kinds; each kind reads its own subset. */
export interface HoverCardAssetsWire {
    frame?: HoverCardAssetWire;
    backgroundTop?: HoverCardAssetWire;
    backgroundMiddle?: HoverCardAssetWire;
    backgroundBottomS?: HoverCardAssetWire;
    backgroundBottomM?: HoverCardAssetWire;
    backgroundBottomL?: HoverCardAssetWire;
    optionButton?: HoverCardAssetWire;
}

export interface HoverCardWire {
    kind: 'mission' | 'event' | 'sprite' | 'texture';
    asset?: HoverCardAssetWire;
    mission?: HoverCardMissionWire;
    event?: HoverCardEventWire;
    cardAssets?: HoverCardAssetsWire;
}

export interface HoverCardResponseWire {
    version: number;
    card: HoverCardWire;
}

// --- response parsing ------------------------------------------------------------

function parseAsset(value: unknown): HoverCardAssetWire | undefined {
    if (typeof value !== 'object' || value === null) {
        return undefined;
    }
    const record = value as Record<string, unknown>;
    if (typeof record.path !== 'string' || record.path === '') {
        return undefined;
    }
    const rootKind = record.rootKind;
    const frames = record.frames;
    const archiveMember = record.archiveMember;
    return {
        sprite: typeof record.sprite === 'string' ? record.sprite : undefined,
        path: record.path,
        logicalPath: typeof record.logicalPath === 'string' ? record.logicalPath : undefined,
        rootKind: rootKind === 'project' || rootKind === 'dependency' || rootKind === 'vanilla' ? rootKind : 'vanilla',
        sourceName: typeof record.sourceName === 'string' ? record.sourceName : undefined,
        extensionFallback: record.extensionFallback === true,
        archiveMember: typeof archiveMember === 'string' && archiveMember !== '' ? archiveMember : undefined,
        frames: typeof frames === 'number' && frames >= 1 ? Math.floor(frames) : undefined,
    };
}

/** `{ language, value }` localisation text, `value` mandatory. */
function parseLocText(value: unknown): { language?: string; value: string } | undefined {
    if (typeof value !== 'object' || value === null) {
        return undefined;
    }
    const record = value as Record<string, unknown>;
    if (typeof record.value !== 'string') {
        return undefined;
    }
    return {
        language: typeof record.language === 'string' ? record.language : undefined,
        value: record.value,
    };
}

/**
 * Validates a `pdc/hoverCard` response. Anything malformed (or a future
 * version) yields `undefined` so the middleware falls back to the legacy
 * hover path instead of rendering a half-card.
 */
export function parseHoverCardResponse(value: unknown): HoverCardResponseWire | undefined {
    if (typeof value !== 'object' || value === null) {
        return undefined;
    }
    const { version, card } = value as Record<string, unknown>;
    if (version !== 1 || typeof card !== 'object' || card === null) {
        return undefined;
    }
    const cardRecord = card as Record<string, unknown>;
    const kind = cardRecord.kind;
    if (kind !== 'mission' && kind !== 'event' && kind !== 'sprite' && kind !== 'texture') {
        return undefined;
    }
    let mission: HoverCardMissionWire | undefined;
    const missionValue = cardRecord.mission;
    if (typeof missionValue === 'object' && missionValue !== null) {
        const record = missionValue as Record<string, unknown>;
        if (typeof record.id !== 'string') {
            return undefined;
        }
        mission = {
            id: record.id,
            icon: typeof record.icon === 'string' ? record.icon : '',
            titleKey: typeof record.titleKey === 'string' ? record.titleKey : '',
            title: parseLocText(record.title),
            required: Array.isArray(record.required)
                ? record.required.filter((item): item is string => typeof item === 'string')
                : [],
        };
    }
    if (kind === 'mission' && !mission) {
        return undefined;
    }
    let event: HoverCardEventWire | undefined;
    const eventValue = cardRecord.event;
    if (typeof eventValue === 'object' && eventValue !== null) {
        const record = eventValue as Record<string, unknown>;
        if (typeof record.id !== 'string') {
            return undefined;
        }
        const options: HoverCardEventOptionWire[] = [];
        if (Array.isArray(record.options)) {
            for (const item of record.options) {
                if (typeof item !== 'object' || item === null) {
                    continue;
                }
                const option = item as Record<string, unknown>;
                if (typeof option.nameKey !== 'string') {
                    continue;
                }
                options.push({ nameKey: option.nameKey, name: parseLocText(option.name) });
            }
        }
        event = {
            sources: Object.fromEntries(Object.entries(record.sources ?? {}).filter(([, value]) => isPreviewLocation(value))),
            conditionalDesc: isPreviewLocation(record.conditionalDesc) ? record.conditionalDesc : undefined,
            id: record.id,
            picture: typeof record.picture === 'string' ? record.picture : undefined,
            titleKey: typeof record.titleKey === 'string' ? record.titleKey : undefined,
            title: parseLocText(record.title),
            descKey: typeof record.descKey === 'string' ? record.descKey : undefined,
            desc: parseLocText(record.desc),
            options,
        };
    }
    if (kind === 'event' && !event) {
        return undefined;
    }
    const asset = parseAsset(cardRecord.asset);
    // Mission and event cards compose from their own chrome; the single
    // asset (icon/picture) is optional for them but mandatory for the
    // single-texture kinds.
    if ((kind === 'sprite' || kind === 'texture') && !asset) {
        return undefined;
    }
    const cardAssetsValue = cardRecord.cardAssets;
    let cardAssets: HoverCardAssetsWire = {};
    if (typeof cardAssetsValue === 'object' && cardAssetsValue !== null) {
        const record = cardAssetsValue as Record<string, unknown>;
        cardAssets = {
            frame: parseAsset(record.frame),
            backgroundTop: parseAsset(record.backgroundTop),
            backgroundMiddle: parseAsset(record.backgroundMiddle),
            backgroundBottomS: parseAsset(record.backgroundBottomS),
            backgroundBottomM: parseAsset(record.backgroundBottomM),
            backgroundBottomL: parseAsset(record.backgroundBottomL),
            optionButton: parseAsset(record.optionButton),
        };
    }
    return { version: 1, card: { kind, asset, mission, event, cardAssets } };
}

export function isPreviewLocation(value: unknown): value is Location {
    const loc = value as Partial<Location> | null;
    const pos = (p: { line: number; character: number } | undefined) =>
        !!p && Number.isSafeInteger(p.line) && p.line >= 0 && Number.isSafeInteger(p.character) && p.character >= 0;
    return typeof loc?.uri === 'string' && /^(file|pdcloc):/.test(loc.uri)
        && pos(loc.range?.start) && pos(loc.range?.end);
}
