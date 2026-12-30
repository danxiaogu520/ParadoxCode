// Mission-tree canvas renderer for the ParadoxCode preview webview.
//
// Consumes the `pdc/missionPreview` wire contract: world-space node/group
// positions, arrow glyph placements, and UTF-16 source ranges for jump-to-source,
// mission-scoped diagnostics. All geometry is presentation-only; the server
// owns layout semantics — including every arrow segment (the renderer maps
// glyph kinds to drawings and never recomputes layout).

(function () {
    'use strict';

    const vscode = window.previewApi || acquireVsCodeApi();

    const NODE_WIDTH = 104;
    const NODE_HEIGHT = 122;

    // The 103px frame and 59px icon share the axis of the 104px mission
    // column. Each ribbon holds one line, starting with the upper ribbon.
    const EMT_ICON_Y = 20;
    const EMT_TITLE_Y = 84;
    const EMT_TITLE_WIDTH = 96;
    const GROUP_HEIGHT = 18;

    function readColors() {
        const styles = getComputedStyle(document.body);
        const themeColor = (name, fallback) => styles.getPropertyValue(name).trim() || fallback;
        return {
            border: themeColor('--vscode-editorIndentGuide-background', '#39414c'),
            borderSelected: themeColor('--vscode-focusBorder', '#4d7cfe'),
            error: themeColor('--vscode-editorError-foreground', '#d55c5c'),
            warning: themeColor('--vscode-editorWarning-foreground', '#d9a13b'),
            text: styles.color || '#d4d8dd',
            dim: themeColor('--vscode-descriptionForeground', '#8a919c'),
            groupBg: themeColor('--vscode-editorWidget-background', 'rgba(42, 50, 64, 0.85)'),
            arrow: themeColor('--vscode-charts-blue', '#4d7cfe'),
            card: themeColor('--vscode-editorWidget-background', '#23282f'),
            errorBg: themeColor('--vscode-inputValidation-errorBackground', 'rgba(58, 31, 31, 0.9)'),
            externalBg: themeColor('--vscode-editorHoverWidget-background', 'rgba(27, 30, 35, 0.8)'),
            texturedText: themeColor('--vscode-editor-foreground', '#ffffff'),
            canvas: 'transparent',
        };
    }

    let COLORS = readColors();
    let FONT_FAMILY = getComputedStyle(document.body).fontFamily || 'sans-serif';

    const canvas = document.getElementById('tree');
    let titleFamily = FONT_FAMILY;
    const status = document.getElementById('status');
    const tooltip = document.getElementById('tooltip');
    const fileBadge = document.getElementById('file');
    const ctx = canvas.getContext('2d');

    // --- localisation ---------------------------------------------------------
    //
    // English fallback table; the extension host sends the real dictionary
    // (matching the current UI language) as the first message, before any
    // data message can paint visible text. Keys must mirror the table in
    // src/i18n.ts (the contract test enforces the pairing).

    const DEFAULT_STRINGS = {
        panelTitle: 'Mission Tree Preview',
        toolbarAria: 'Mission preview controls',
        canvasAria: 'Mission tree preview',
        fit: 'Fit',
        fitTitle: 'Fit mission tree (F)',
        zoomOutTitle: 'Zoom out (-)',
        zoomInTitle: 'Zoom in (+)',
        searchPlaceholder: 'Search missions…',
        searchAria: 'Search missions by title or id',
        resultsAria: 'Matching missions',
        series: 'Series',
        seriesCount: 'Series ({0}/{1})',
        seriesAria: 'Mission series visibility',
        all: 'All',
        none: 'None',
        seriesHiddenSuffix: ' · series hidden',
        slot: 'Slot {0}',
        missionAria: 'Mission {0}',
        noPreview: 'No preview available.',
        statusMissions: '{0} missions',
        errorSingular: '{0} error',
        errorPlural: '{0} errors',
        warningSingular: '{0} warning',
        warningPlural: '{0} warnings',
        flagError: 'error',
        flagWarning: 'warning',
    };

    const strings = { ...DEFAULT_STRINGS };

    function t(key, ...args) {
        const template = strings[key] ?? DEFAULT_STRINGS[key] ?? key;
        return template.replace(/\{(\d+)\}/g, (match, index) => (
            index < args.length ? String(args[index]) : match
        ));
    }

    function applyStaticStrings() {
        document.title = t('panelTitle');
        for (const element of document.querySelectorAll('[data-i18n]')) {
            element.textContent = t(element.dataset.i18n);
        }
        for (const element of document.querySelectorAll('[data-i18n-title]')) {
            element.title = t(element.dataset.i18nTitle);
        }
        for (const element of document.querySelectorAll('[data-i18n-placeholder]')) {
            element.placeholder = t(element.dataset.i18nPlaceholder);
        }
        for (const element of document.querySelectorAll('[data-i18n-aria-label]')) {
            element.setAttribute('aria-label', t(element.dataset.i18nAriaLabel));
        }
    }

    let preview = null;
    let hovered = null; // { kind: 'node'|'group', index, rect }
    let pan = { x: 0, y: 0 };
    let zoom = 1;
    let fitting = true;
    let viewWidth = 0;
    let viewHeight = 0;
    let press = null; // { clientX, clientY, hit, panning, panX, panY }
    let keyboardIndex = -1;
    let options = {
        zoomSensitivity: 1,
        showTextures: true,
        showExternalPrerequisites: true,
        showDiagnostics: true,
        gameFonts: false,
        fontFamily: '',
    };
    let drawPending = false;
    let groupWidths = new WeakMap();
    let externalWidths = new Map();
    let externalByNode = new Map();
    let titleLayouts = new WeakMap();

    // Pointer and wheel events can arrive much faster than the browser can
    // paint. Coalescing them into one frame keeps a large tree from being
    // rendered once per event while preserving the latest pan/zoom/hover
    // state.
    function scheduleDraw() {
        if (drawPending) {
            return;
        }
        drawPending = true;
        window.requestAnimationFrame(() => {
            drawPending = false;
            drawFrame();
        });
    }

    function refreshTheme() {
        COLORS = readColors();
        FONT_FAMILY = getComputedStyle(document.body).fontFamily || 'sans-serif';
        titleFamily = getComputedStyle(canvas).fontFamily || FONT_FAMILY;
        groupWidths = new WeakMap();
        externalWidths.clear();
        titleLayouts = new WeakMap();
    }

    // VS Code changes the webview theme by updating body attributes. Refresh
    // the small theme cache only when that happens, rather than on every paint.
    if (typeof MutationObserver !== 'undefined') {
        new MutationObserver(() => {
            refreshTheme();
            scheduleDraw();
        }).observe(document.body, { attributes: true, attributeFilter: ['class', 'style'] });
    }

    // First paint may have measured fallback glyphs while a face was loading.
    document.fonts?.addEventListener('loadingdone', () => {
        titleLayouts = new WeakMap();
        scheduleDraw();
    });

    function resize() {
        const saved = preview && viewport();
        refreshTheme();
        const dpr = window.devicePixelRatio || 1;
        viewWidth = canvas.clientWidth;
        viewHeight = canvas.clientHeight;
        canvas.width = Math.round(viewWidth * dpr);
        canvas.height = Math.round(viewHeight * dpr);
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        if (saved) restoreViewport(saved);
        scheduleDraw();
    }

    function toScreen(wx, wy) {
        return { x: wx * zoom + pan.x, y: wy * zoom + pan.y };
    }

    function toWorld(sx, sy) {
        return { x: (sx - pan.x) / zoom, y: (sy - pan.y) / zoom };
    }

    function worldRectVisible(x, y, width, height, padding = 32) {
        const left = (-pan.x - padding) / zoom;
        const top = (-pan.y - padding) / zoom;
        const right = (canvas.clientWidth - pan.x + padding) / zoom;
        const bottom = (canvas.clientHeight - pan.y + padding) / zoom;
        return x + width >= left && x <= right && y + height >= top && y <= bottom;
    }

    function fitView() {
        fitting = true;
        if (!preview || (preview.nodes.length === 0 && preview.groups.length === 0)) {
            pan = { x: 24, y: 24 };
            zoom = 1;
            return;
        }
        let minX = Infinity;
        let minY = Infinity;
        let maxX = -Infinity;
        let maxY = -Infinity;
        for (const group of preview.groups) {
            if (!isTreeVisible(group.tree)) {
                continue;
            }
            minX = Math.min(minX, group.x);
            minY = Math.min(minY, group.y);
            maxX = Math.max(maxX, group.x + NODE_WIDTH);
            maxY = Math.max(maxY, group.y + GROUP_HEIGHT);
        }
        for (const node of preview.nodes) {
            if (!isTreeVisible(node.tree)) {
                continue;
            }
            minX = Math.min(minX, node.x);
            minY = Math.min(minY, node.y);
            maxX = Math.max(maxX, node.x + NODE_WIDTH);
            maxY = Math.max(maxY, node.y + NODE_HEIGHT);
        }
        if (!Number.isFinite(minX)) {
            pan = { x: 24, y: 24 };
            zoom = 1;
            return;
        }
        const margin = 48;
        const width = maxX - minX;
        const height = maxY - minY;
        const zoomX = Math.max(1, canvas.clientWidth - margin * 2) / width;
        const zoomY = Math.max(1, canvas.clientHeight - margin * 2) / height;
        zoom = Math.min(zoomX, zoomY, 1.5);
        pan = {
            x: (canvas.clientWidth - width * zoom) / 2 - minX * zoom,
            y: (canvas.clientHeight - height * zoom) / 2 - minY * zoom,
        };
    }

    // Session viewport memory: refreshing the same document must never move
    // the view, and switching between mission files remembers each document's
    // pan/zoom across renderer switches in this preview panel.
    let lastDocumentUri = null;
    const previous = vscode.getState()?.mission;
    const viewportsByDocument = new Map(previous?.views);
    function viewport() {
        return { x: pan.x, y: pan.y, zoom, fitting, width: viewWidth, height: viewHeight };
    }

    function restoreViewport(saved) {
        if (!saved || saved.fitting) {
            fitView();
            return;
        }
        // Keep the same world point under the center after resizing a split
        // editor or returning from another tab. Older snapshots lack a size.
        fitting = false;
        zoom = saved.zoom;
        pan = {
            x: saved.x + (viewWidth - (saved.width ?? viewWidth)) / 2,
            y: saved.y + (viewHeight - (saved.height ?? viewHeight)) / 2,
        };
    }

    function saveViewport() {
        if (!lastDocumentUri) return;
        viewportsByDocument.set(lastDocumentUri, viewport());
        vscode.setState({ ...vscode.getState(), mission: {
            views: [...viewportsByDocument],
            hidden: savedVisibility(),
        } });
    }
    window.addEventListener('previewLeave', saveViewport);
    window.addEventListener('pagehide', saveViewport);

    const { syncSeriesState, isTreeVisible, revealTree, savedVisibility, runSearch, renderSeriesList } =
        window.createMissionControls({
            previous, getPreview: () => preview, nodeWidth: NODE_WIDTH, t, plainTitle,
            postJump, centerMission, scheduleDraw, renderSummary,
        });

    // Snapshot the outgoing document's viewport and adopt the incoming one
    // (remembered view, or a fit for a first look). Call after `setPreview`
    // so `fitView` can measure the new payload.
    function switchDocument(documentUri) {
        const changed = documentUri !== lastDocumentUri;
        if (changed && lastDocumentUri !== null) {
            viewportsByDocument.set(lastDocumentUri, viewport());
        }
        if (changed) {
            lastDocumentUri = documentUri;
        }
        syncSeriesState(documentUri);
        if (changed) restoreViewport(viewportsByDocument.get(documentUri));
    }

    // Zooms around the current view center (keyboard and toolbar zoom have no
    // cursor anchor; the wheel handler keeps its own cursor-anchored math).
    function zoomBy(factor) {
        fitting = false;
        const sx = canvas.clientWidth / 2;
        const sy = canvas.clientHeight / 2;
        const world = toWorld(sx, sy);
        zoom = Math.min(2.5, Math.max(0.35, zoom * factor));
        pan.x = sx - world.x * zoom;
        pan.y = sy - world.y * zoom;
        scheduleDraw();
    }

    function roundRect(x, y, w, h, r) {
        ctx.beginPath();
        ctx.moveTo(x + r, y);
        ctx.arcTo(x + w, y, x + w, y + h, r);
        ctx.arcTo(x + w, y + h, x, y + h, r);
        ctx.arcTo(x, y + h, x, y, r);
        ctx.arcTo(x, y, x + w, y, r);
        ctx.closePath();
    }

    function nodeColor(node) {
        if (options.showDiagnostics && node.hasError) {
            return COLORS.error;
        }
        if (options.showDiagnostics && node.hasWarning) {
            return COLORS.warning;
        }
        return COLORS.border;
    }

    function groupWidth(group) {
        let width = groupWidths.get(group);
        if (width === undefined) {
            ctx.font = `11px ${FONT_FAMILY}`;
            width = Math.max(ctx.measureText(group.label).width + 16, 60);
            groupWidths.set(group, width);
        }
        return width;
    }

    // Labels stay within their column even when the whole tree is zoomed
    // out. Painting and hit testing must use the same screen-space box.
    function groupRect(group) {
        const pos = toScreen(group.x + NODE_WIDTH / 2, group.y);
        const w = Math.min(groupWidth(group), (NODE_WIDTH - 4) * zoom);
        const h = GROUP_HEIGHT * Math.min(1, zoom);
        return { x: pos.x - w / 2, y: pos.y, w, h };
    }

    function externalLabelWidth(label) {
        let width = externalWidths.get(label);
        if (width === undefined) {
            ctx.font = `10px ${FONT_FAMILY}`;
            width = ctx.measureText(label).width + 8;
            externalWidths.set(label, width);
        }
        return width;
    }

    function nodeKey(node) {
        return `${node.tree}:${node.mission}`;
    }

    function setPreview(next) {
        preview = next;
        titleLayouts = new WeakMap();
        externalByNode = new Map();
        for (const external of next.external || []) {
            const key = `${external.tree}:${external.mission}`;
            const entries = externalByNode.get(key);
            if (entries) {
                entries.push(external);
            } else {
                externalByNode.set(key, [external]);
            }
        }
        groupWidths = new WeakMap();
        externalWidths.clear();
    }

    function nodeAt(sx, sy) {
        if (!preview) {
            return null;
        }
        for (let i = preview.nodes.length - 1; i >= 0; i -= 1) {
            const node = preview.nodes[i];
            if (!isTreeVisible(node.tree)) continue;
            const pos = toScreen(node.x, node.y);
            const w = NODE_WIDTH * zoom;
            const h = NODE_HEIGHT * zoom;
            if (sx >= pos.x && sx <= pos.x + w && sy >= pos.y && sy <= pos.y + h) {
                return { kind: 'node', index: i, node, rect: { x: pos.x, y: pos.y, w, h } };
            }
        }
        for (let i = 0; i < preview.groups.length; i += 1) {
            const group = preview.groups[i];
            if (!isTreeVisible(group.tree)) continue;
            const rect = groupRect(group);
            if (sx >= rect.x && sx <= rect.x + rect.w && sy >= rect.y && sy <= rect.y + rect.h) {
                return { kind: 'group', index: i, node: group, rect };
            }
        }
        return null;
    }

    const { parseLocFormat } = window.LocFormat;
    const { setAssets, textureImage, textureUrls, styledLines, lineWidth, titleFont, drawStyledLine } =
        window.createMissionAssets(ctx, () => options.showTextures, () => {
            titleLayouts = new WeakMap();
        }, scheduleDraw);

    // Draws a texture at world coordinates at its natural pixel size.
    function drawImageWorld(image, wx, wy) {
        if (!image) {
            return;
        }
        ctx.drawImage(
            image,
            wx * zoom + pan.x,
            wy * zoom + pan.y,
            image.width * zoom,
            image.height * zoom,
        );
    }

    function drawGroups() {
        if (!preview) {
            return;
        }
        const scale = Math.min(1, zoom);
        for (const group of preview.groups) {
            if (!isTreeVisible(group.tree)) {
                continue;
            }
            if (!worldRectVisible(group.x, group.y, NODE_WIDTH, GROUP_HEIGHT)) {
                continue;
            }
            const { x, y, w, h } = groupRect(group);
            const hoveredGroup = hovered && hovered.kind === 'group' && hovered.node === group;
            ctx.fillStyle = COLORS.groupBg;
            roundRect(x, y, w, h, 4 * scale);
            ctx.fill();
            ctx.strokeStyle = hoveredGroup ? COLORS.borderSelected : COLORS.border;
            ctx.lineWidth = 1;
            ctx.stroke();
            ctx.fillStyle = COLORS.dim;
            ctx.font = `${11 * scale}px ${FONT_FAMILY}`;
            ctx.textAlign = 'center';
            ctx.textBaseline = 'middle';
            ctx.fillText(group.label, x + w / 2, y + h / 2, w - 12 * scale);
        }
    }

    function drawExternal(node, pos) {
        if (!preview || !options.showExternalPrerequisites) {
            return;
        }
        const external = externalByNode.get(nodeKey(node));
        if (!external) {
            return;
        }
        ctx.font = `10px ${FONT_FAMILY}`;
        for (const ext of external) {
            const label = `↥ ${ext.label}`;
            ctx.fillStyle = COLORS.externalBg;
            const width = externalLabelWidth(label);
            roundRect(pos.x, pos.y - 22 * zoom, width, 16, 3);
            ctx.fill();
            ctx.fillStyle = COLORS.warning;
            ctx.textAlign = 'left';
            ctx.textBaseline = 'middle';
            ctx.fillText(label, pos.x + 4, pos.y - 22 * zoom + 8);
        }
    }

    // Draws the node title centered inside the cell. With a game font it
    // renders §-coloured text glyph-by-glyph from the bitmap atlas (the
    // frame's lower slot in textured mode); otherwise the same styled
    // pipeline falls back to the system font. The raw id stays visible
    // (dimmed) when a localised title is shown.
    function titleLines(node, label, width, layout) {
        let cached = titleLayouts.get(node);
        if (!cached || cached.width !== width || cached.zoom !== zoom
            || cached.font !== layout.font || cached.sysFont !== layout.sysFont) {
            const lines = styledLines(label, width, layout).slice(0, 2);
            cached = { width, zoom, font: layout.font, sysFont: layout.sysFont,
                lines: lines.map((tokens) => ({ tokens, width: lineWidth(tokens, layout) })) };
            titleLayouts.set(node, cached);
        }
        return cached.lines;
    }

    function drawNodeTitle(node, pos, w, textured) {
        const title = node.title ? node.title.value : '';
        const label = title || node.id;
        const font = options.gameFonts ? titleFont(node.title) : null;
        // Keep two lines within the frame's 38px title slot. The native
        // bold face follows vic_18's 13px baseline and 18px line spacing.
        const size = (font ? font.base : 14) * zoom;
        const layout = {
            font,
            zoom,
            defaultColor: textured ? COLORS.texturedText : COLORS.text,
            baseline: (font ? font.base : 13) * zoom,
            flagHeight: size,
            sysFont: `bold ${size}px ${titleFamily}`,
        };
        const lineHeight = (font && !textured ? font.lineHeight : 18) * zoom;
        const slotWidth = textured ? EMT_TITLE_WIDTH * zoom : w - 12;
        const lines = titleLines(node, label, slotWidth, layout);
        const blockHeight = lines.length * lineHeight;
        const startY = textured
            ? pos.y + EMT_TITLE_Y * zoom
            : pos.y + (NODE_HEIGHT * zoom - blockHeight) / 2;
        lines.forEach((line, index) => {
            drawStyledLine(line.tokens, pos.x + (w - line.width) / 2, startY + index * lineHeight, layout);
        });
        if (!textured && title) {
            ctx.fillStyle = COLORS.dim;
            ctx.font = `${Math.max(8, 9 * zoom)}px ${FONT_FAMILY}`;
            ctx.textAlign = 'center';
            ctx.textBaseline = 'middle';
            ctx.fillText(node.id, pos.x + w / 2, startY + blockHeight + lineHeight);
        }
    }

    // EMT-style node: the mission icon under the game frame texture, with a
    // white bold title in the frame's slot and diagnostic/selection overlays.
    function drawNodeTextured(node, i, pos, frame) {
        const w = NODE_WIDTH * zoom;
        const h = NODE_HEIGHT * zoom;
        const isHovered = hovered && hovered.kind === 'node' && hovered.index === i;
        const centerX = node.x + NODE_WIDTH / 2;
        const icon = textureImage(node.icon);
        if (icon) drawImageWorld(icon, centerX - icon.naturalWidth / 2, node.y + EMT_ICON_Y);
        drawImageWorld(frame, centerX - frame.naturalWidth / 2, node.y);
        if (isHovered || (options.showDiagnostics && (node.hasError || node.hasWarning))) {
            ctx.strokeStyle = isHovered ? COLORS.borderSelected : nodeColor(node);
            ctx.lineWidth = isHovered ? 3 : 2;
            roundRect(pos.x, pos.y, w, h, 4 * zoom);
            ctx.stroke();
        }
        drawNodeTitle(node, pos, w, true);
        drawExternal(node, pos);
    }

    function drawNode(node, i, frame) {
        if (!worldRectVisible(node.x, node.y, NODE_WIDTH, NODE_HEIGHT, 36)) {
            return;
        }
        const pos = toScreen(node.x, node.y);
        if (frame) {
            drawNodeTextured(node, i, pos, frame);
            return;
        }
        // Texture-less fallback: a schematic card with color-coded borders.
        const w = NODE_WIDTH * zoom;
        const h = NODE_HEIGHT * zoom;
        const isHovered = hovered && hovered.kind === 'node' && hovered.index === i;
        ctx.fillStyle = options.showDiagnostics && node.hasError
            ? COLORS.errorBg
            : COLORS.card;
        roundRect(pos.x, pos.y, w, h, 6 * zoom);
        ctx.fill();
        ctx.strokeStyle = isHovered ? COLORS.borderSelected : nodeColor(node);
        ctx.lineWidth = isHovered ? 2 : 1;
        ctx.stroke();
        drawNodeTitle(node, pos, w, false);
        drawExternal(node, pos);
    }

    function drawFrame() {
        ctx.clearRect(0, 0, canvas.clientWidth, canvas.clientHeight);
        if (!preview) {
            return;
        }
        window.drawMissionArrows(preview, {
            ctx, zoom, color: COLORS.arrow, nodeWidth: NODE_WIDTH,
            worldRectVisible, toScreen, textureImage, drawImageWorld, isTreeVisible,
        });
        drawGroups();
        const frame = textureImage('GFX_mission_icons_frame');
        preview.nodes.forEach((node, index) => {
            if (isTreeVisible(node.tree)) {
                drawNode(node, index, frame);
            }
        });
    }

    function showStatus(message) {
        status.textContent = message;
        status.classList.add('visible');
        scheduleDraw();
    }

    // The preview pins to the most recently focused mission file, so the tree
    // on screen can belong to a different document than the active editor; the
    // badge names it. documentUri is the percent-encoded URI string from the
    // payload.
    function setFileBadge(documentUri) {
        let decoded = documentUri;
        try {
            decoded = decodeURIComponent(documentUri);
        } catch (error) {
            // Malformed percent sequences: keep the raw URI text.
        }
        const slash = decoded.lastIndexOf('/');
        fileBadge.textContent = slash === -1 ? decoded : decoded.slice(slash + 1);
        fileBadge.title = decoded;
        fileBadge.hidden = false;
    }

    function hideStatus() {
        status.classList.remove('visible');
    }

    function renderSummary() {
        if (!preview || !options.showDiagnostics) {
            hideStatus();
            return;
        }
        const visible = preview.nodes.filter((node) => isTreeVisible(node.tree));
        const errors = visible.filter((node) => node.hasError).length;
        const warnings = visible.filter((node) => node.hasWarning).length;
        if (errors + warnings > 0) {
            showStatus([
                t('statusMissions', visible.length),
                errors === 1 ? t('errorSingular', errors) : t('errorPlural', errors),
                warnings === 1 ? t('warningSingular', warnings) : t('warningPlural', warnings),
            ].join(' · '));
        } else {
            hideStatus();
        }
    }

    // §-stripped localised titles, cached per payload node. Search and the
    // plain-text labels must not match against colour codes.
    const plainTitles = new WeakMap();

    function plainTitle(node) {
        let plain = plainTitles.get(node);
        if (plain === undefined) {
            plain = node.title && node.title.value ? parseLocFormat(node.title.value).plain : '';
            plainTitles.set(node, plain);
        }
        return plain;
    }

    function nodeLabel(node) {
        const title = plainTitle(node) || node.id;
        const flags = [];
        if (options.showDiagnostics && node.hasError) flags.push('error');
        if (options.showDiagnostics && node.hasWarning) flags.push('warning');
        return `${title}${flags.length ? ` · ${flags.join(', ')}` : ''}`;
    }

    function postJump(hit) {
        if (!preview || !hit) {
            return;
        }
        const node = hit.node;
        vscode.postMessage({
            type: hit.kind === 'group' ? 'openGroup' : 'jump',
            uri: preview.documentUri,
            range: node.sourceRange || null,
        });
    }

    function centerMission(index) {
        fitting = false;
        const node = preview.nodes[index];
        pan.x = canvas.clientWidth / 2 - (node.x + NODE_WIDTH / 2) * zoom;
        pan.y = canvas.clientHeight / 2 - (node.y + NODE_HEIGHT / 2) * zoom;
        hovered = { kind: 'node', index, node, rect: null };
        keyboardIndex = index;
        scheduleDraw();
    }

    function showTooltip(hit, clientX, clientY) {
        if (!tooltip || !hit) {
            return;
        }
        const node = hit.node;
        if (hit.kind === 'group') {
            tooltip.textContent = node.label;
        } else {
            // §-coloured spans: the tooltip mirrors the canvas colour model
            // (system font — the bitmap font only exists as an atlas).
            tooltip.replaceChildren();
            const titleLine = document.createElement('div');
            titleLine.style.fontFamily = titleFamily;
            titleLine.style.fontWeight = '700';
            const label = (node.title && node.title.value) || node.id;
            for (const segment of parseLocFormat(label).segments) {
                const flag = options.showTextures && segment.flag && textureUrls[segment.text];
                if (flag) {
                    const image = document.createElement('img');
                    image.className = 'loc-flag';
                    image.alt = segment.text;
                    image.src = flag;
                    titleLine.appendChild(image);
                    continue;
                }
                const span = document.createElement('span');
                span.textContent = segment.text;
                if (segment.color) {
                    span.style.color = segment.color;
                }
                titleLine.appendChild(span);
            }
            const flags = [];
            if (options.showDiagnostics && node.hasError) flags.push(t('flagError'));
            if (options.showDiagnostics && node.hasWarning) flags.push(t('flagWarning'));
            const keyLine = document.createElement('div');
            keyLine.className = 'tooltip-dim';
            keyLine.textContent = flags.length
                ? `${node.titleKey || node.id} · ${flags.join(', ')}`
                : node.titleKey || node.id;
            tooltip.append(titleLine, keyLine);
        }
        tooltip.style.left = `${Math.min(clientX + 12, window.innerWidth - 380)}px`;
        tooltip.style.top = `${Math.min(clientY + 12, window.innerHeight - 100)}px`;
        tooltip.classList.add('visible');
        tooltip.setAttribute('aria-hidden', 'false');
    }

    function hideTooltip() {
        if (!tooltip) {
            return;
        }
        tooltip.classList.remove('visible');
        tooltip.setAttribute('aria-hidden', 'true');
    }

    function focusNode(index, step = 1) {
        if (!preview || preview.nodes.length === 0) {
            return;
        }
        keyboardIndex = (index + preview.nodes.length) % preview.nodes.length;
        // Keyboard focus steps over hidden-series nodes in the move direction.
        for (let i = 0; i < preview.nodes.length && !isTreeVisible(preview.nodes[keyboardIndex].tree); i += 1) {
            keyboardIndex = (keyboardIndex + step + preview.nodes.length) % preview.nodes.length;
        }
        const node = preview.nodes[keyboardIndex];
        hovered = { kind: 'node', index: keyboardIndex, node, rect: null };
        canvas.setAttribute('aria-label', t('missionAria', nodeLabel(node)));
        scheduleDraw();
    }

    window.addEventListener('message', (event) => {
        const message = event.data;
        if (message.type === 'i18n') {
            Object.assign(strings, message.strings);
            document.documentElement.lang = message.language;
            applyStaticStrings();
            runSearch();
            renderSeriesList();
            renderSummary();
        } else if (message.type === 'preview') {
            setPreview(message.payload);
            switchDocument(message.payload.documentUri);
            setFileBadge(message.payload.documentUri);
            keyboardIndex = -1;
            if (Number.isInteger(message.focusMission) && preview.nodes[message.focusMission]) {
                revealTree(preview.nodes[message.focusMission].tree);
                centerMission(message.focusMission);
            }
            hideStatus();
            scheduleDraw();
            runSearch();
            renderSeriesList();
            renderSummary();
        } else if (message.type === 'empty' || message.type === 'error') {
            preview = null;
            fileBadge.hidden = true;
            runSearch();
            renderSeriesList();
            hideTooltip();
            showStatus(message.message || t('noPreview'));
        } else if (message.type === 'assets') {
            setAssets(message);
        } else if (message.type === 'options') {
            if (options.showTextures !== (message.showTextures !== false)) titleLayouts = new WeakMap();
            const fontFamily = message.fontFamily || '';
            if (options.fontFamily !== fontFamily) {
                canvas.style.fontFamily = fontFamily;
                // CanvasRenderingContext2D.font needs the resolved VS Code family.
                titleFamily = getComputedStyle(canvas).fontFamily || FONT_FAMILY;
            }
            options = {
                zoomSensitivity: Math.min(2, Math.max(0.5, Number(message.zoomSensitivity) || 1)),
                showTextures: message.showTextures !== false,
                showExternalPrerequisites: message.showExternalPrerequisites !== false,
                showDiagnostics: message.showDiagnostics !== false,
                gameFonts: message.gameFonts === true,
                fontFamily,
            };
            renderSummary();
            scheduleDraw();
        }
    });

    // Press then decide: a move beyond the threshold pans (even when the
    // press started on a node), a release without movement jumps to source.
    const DRAG_THRESHOLD_PX = 3;

    canvas.addEventListener('mousedown', (event) => {
        const rect = canvas.getBoundingClientRect();
        const hit = nodeAt(event.clientX - rect.left, event.clientY - rect.top);
        press = {
            clientX: event.clientX,
            clientY: event.clientY,
            hit,
            panning: false,
            panX: pan.x,
            panY: pan.y,
        };
    });

    window.addEventListener('mousemove', (event) => {
        if (press) {
            const dx = event.clientX - press.clientX;
            const dy = event.clientY - press.clientY;
            if (!press.panning && Math.hypot(dx, dy) > DRAG_THRESHOLD_PX) {
                press.panning = true;
            }
            if (press.panning) {
                fitting = false;
                pan.x = press.panX + dx;
                pan.y = press.panY + dy;
                scheduleDraw();
                return;
            }
        }
        const rect = canvas.getBoundingClientRect();
        const next = nodeAt(event.clientX - rect.left, event.clientY - rect.top);
        const changed = (hovered === null) !== (next === null) ||
            (hovered && next && hovered.index !== next.index);
        if (changed) {
            hovered = next;
            scheduleDraw();
        }
        if (next) showTooltip(next, event.clientX, event.clientY);
        else hideTooltip();
    });

    window.addEventListener('mouseup', () => {
        if (press && !press.panning && press.hit) {
            postJump(press.hit);
        }
        press = null;
    });

    canvas.addEventListener('mouseleave', hideTooltip);

    canvas.addEventListener('wheel', (event) => {
        event.preventDefault();
        fitting = false;
        const rect = canvas.getBoundingClientRect();
        const sx = event.clientX - rect.left;
        const sy = event.clientY - rect.top;
        const factor = Math.pow(1.0015, -event.deltaY * options.zoomSensitivity);
        const nextZoom = Math.min(2.5, Math.max(0.35, zoom * factor));
        const world = toWorld(sx, sy);
        zoom = nextZoom;
        pan.x = sx - world.x * zoom;
        pan.y = sy - world.y * zoom;
        scheduleDraw();
    }, { passive: false });

    canvas.addEventListener('dblclick', () => {
        fitView();
        scheduleDraw();
    });

    canvas.addEventListener('keydown', (event) => {
        if (!preview) {
            return;
        }
        if (event.key === 'ArrowDown' || event.key === 'ArrowRight') {
            event.preventDefault();
            focusNode(keyboardIndex + 1, 1);
        } else if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') {
            event.preventDefault();
            focusNode(keyboardIndex - 1, -1);
        } else if (event.key === 'Enter' && keyboardIndex >= 0) {
            event.preventDefault();
            postJump({ kind: 'node', node: preview.nodes[keyboardIndex], index: keyboardIndex });
        } else if (event.key === '+' || event.key === '=') {
            event.preventDefault();
            zoomBy(1.15);
        } else if (event.key === '-') {
            event.preventDefault();
            zoomBy(1 / 1.15);
        } else if (event.key.toLowerCase() === 'f') {
            event.preventDefault();
            fitView();
            scheduleDraw();
        }
    });

    document.getElementById('fit')?.addEventListener('click', () => { fitView(); scheduleDraw(); });
    document.getElementById('zoom-in')?.addEventListener('click', () => zoomBy(1.15));
    document.getElementById('zoom-out')?.addEventListener('click', () => zoomBy(1 / 1.15));

    window.addEventListener('resize', resize);
    resize();
    vscode.postMessage({ type: 'ready' });
})();
