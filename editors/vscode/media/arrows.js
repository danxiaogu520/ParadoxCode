'use strict';

// Arrow geometry comes from the server. Draw each run with the current
// viewport, including the continuous fallback for missing texture tiles.
window.drawMissionArrows = function (preview, {
    ctx, zoom, color, nodeWidth, worldRectVisible, toScreen, textureImage, drawImageWorld, isTreeVisible,
}) {
    // Arrow glyph world metrics, mirroring `game::eu4::mission::geometry`:
    // horizontal tiles span one flush column width; vertical fallback tiles
    // span a node bottom edge to the end-offset level.
    const ARROW_TILE_HEIGHT = 20;
    const ARROW_TILE_WIDTH = nodeWidth;

    function drawArrowHead(pos, direction) {
        const s = 7 * zoom;
        const w = 4 * zoom;
        const tip = 6 * zoom;
        ctx.fillStyle = color;
        ctx.beginPath();
        if (direction === 'down') {
            ctx.moveTo(pos.x - s, pos.y - w);
            ctx.lineTo(pos.x + s, pos.y - w);
            ctx.lineTo(pos.x, pos.y + tip);
        } else if (direction === 'right') {
            ctx.moveTo(pos.x - w, pos.y - s);
            ctx.lineTo(pos.x - w, pos.y + s);
            ctx.lineTo(pos.x + tip, pos.y);
        } else {
            ctx.moveTo(pos.x + w, pos.y - s);
            ctx.lineTo(pos.x + w, pos.y + s);
            ctx.lineTo(pos.x - tip, pos.y);
        }
        ctx.closePath();
        ctx.fill();
    }

    // Runs a vertical stroke between two glyph anchors (world coordinates).
    function strokeVertical(from, to) {
        const minY = Math.min(from.y, to.y);
        const maxY = Math.max(from.y, to.y);
        if (!worldRectVisible(from.x - 2, minY, 4, maxY - minY)) {
            return;
        }
        const a = toScreen(from.x, from.y);
        const b = toScreen(to.x, to.y);
        ctx.strokeStyle = color;
        ctx.lineWidth = 2.5;
        ctx.beginPath();
        ctx.moveTo(a.x, a.y);
        ctx.lineTo(b.x, b.y);
        ctx.stroke();
    }

    // Draws one server-placed arrow segment: its game texture when the asset
    // pipeline delivered one (EMT-style tile assembly), or a schematic stroke.
    function drawArrowSegment(segment, image = textureImage(segment.texture)) {
        const width = segment.glyph === 'horizontalSkipSlot' ? ARROW_TILE_WIDTH : 14;
        const height = segment.glyph === 'verticalTile' || segment.glyph === 'verticalSkipTier'
            ? ARROW_TILE_HEIGHT
            : 14;
        if (!worldRectVisible(segment.x, segment.y, width, height)) {
            return;
        }
        if (image) {
            drawImageWorld(image, segment.x, segment.y);
            return;
        }
        const pos = toScreen(segment.x, segment.y);
        ctx.strokeStyle = color;
        ctx.lineWidth = 2.5;
        switch (segment.glyph) {
            case 'verticalTile':
            case 'verticalSkipTier': {
                ctx.beginPath();
                ctx.moveTo(pos.x, pos.y);
                ctx.lineTo(pos.x, pos.y + ARROW_TILE_HEIGHT * zoom);
                ctx.stroke();
                break;
            }
            case 'horizontalSkipSlot': {
                ctx.beginPath();
                ctx.moveTo(pos.x, pos.y);
                ctx.lineTo(pos.x + ARROW_TILE_WIDTH * zoom, pos.y);
                ctx.stroke();
                break;
            }
            case 'end':
                drawArrowHead(pos, 'down');
                break;
            case 'rightOut':
            case 'rightIn':
                drawArrowHead(pos, 'right');
                break;
            case 'leftOut':
            case 'leftIn':
                drawArrowHead(pos, 'left');
                break;
        }
    }

    // Draws all arrow segments. When textures are available every glyph is
    // drawn as its tile (vertical runs become continuous automatically);
    // without textures, vertical runs chain into one continuous stroke.
    if (!preview) {
        return;
    }
    let chain = null; // { x, y } of the previous vertical glyph in this run
    for (const segment of preview.arrows) {
        // A run disappears when either endpoint's series is hidden — the
        // dependent (`tree`) or the prerequisite (`from`) — so no arrow
        // ever dangles into or out of empty space.
        if (!isTreeVisible(segment.tree) || !isTreeVisible(segment.from)) {
            chain = null;
            continue;
        }
        const image = textureImage(segment.texture);
        if (image) {
            chain = null;
            drawArrowSegment(segment, image);
        } else if (segment.glyph === 'verticalTile' || segment.glyph === 'verticalSkipTier') {
            if (chain) {
                strokeVertical(chain, segment);
            }
            chain = { x: segment.x, y: segment.y };
        } else if (segment.glyph === 'end') {
            if (chain) {
                strokeVertical(chain, segment);
            }
            chain = null;
            drawArrowSegment(segment, null);
        } else {
            chain = null; // heads and horizontal tiles end any vertical chain
            drawArrowSegment(segment, null);
        }
    }
};
