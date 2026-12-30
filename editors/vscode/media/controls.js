'use strict';

// Keep search selection and series visibility local to one preview panel.
// The renderer owns the viewport and the current server payload.
window.createMissionControls = function ({
    previous, getPreview, nodeWidth, t, plainTitle, postJump, centerMission, scheduleDraw, renderSummary,
}) {
    const seriesEntries = document.getElementById('series-entries');
    const seriesSummary = document.getElementById('series-summary');
    const searchInput = document.getElementById('search');
    const searchResults = document.getElementById('search-results');

    let lastDocumentUri = null;
    // Keep visibility per document and tree id so edits can reorder series
    // without changing which ones are hidden.
    const hiddenByDocument = new Map(previous?.hidden);
    let hiddenTreeIds = new Set();
    let treeIds = []; // tree index -> series id, rebuilt per payload

    function isTreeVisible(treeIndex) {
        return !hiddenTreeIds.has(treeIds[treeIndex]);
    }

    // Rebuild the index -> series id table from the payload and drop hidden
    // ids that no longer exist (their series were deleted or renamed).
    function syncSeriesState(documentUri) {
        const preview = getPreview();
        if (documentUri !== lastDocumentUri) {
            if (lastDocumentUri !== null) hiddenByDocument.set(lastDocumentUri, hiddenTreeIds);
            lastDocumentUri = documentUri;
            hiddenTreeIds = new Set(hiddenByDocument.get(documentUri) || []);
        }
        treeIds = [];
        for (const group of preview.groups) {
            treeIds[group.tree] = group.label;
        }
        const existing = new Set(treeIds.filter(Boolean));
        hiddenTreeIds = new Set([...hiddenTreeIds].filter((id) => existing.has(id)));
        hiddenByDocument.set(lastDocumentUri, hiddenTreeIds);
    }

    // --- mission search ------------------------------------------------------

    const SEARCH_RESULT_LIMIT = 50;
    let searchMatches = []; // node indices, in payload order
    let searchSelected = -1;

    function runSearch() {
        const preview = getPreview();
        const query = (searchInput?.value ?? '').trim().toLowerCase();
        searchMatches = [];
        if (query && preview) {
            for (let i = 0; i < preview.nodes.length && searchMatches.length < SEARCH_RESULT_LIMIT; i += 1) {
                const node = preview.nodes[i];
                const title = plainTitle(node);
                if (node.id.toLowerCase().includes(query) || title.toLowerCase().includes(query)) {
                    searchMatches.push(i);
                }
            }
        }
        searchSelected = -1;
        renderSearchResults();
    }

    // Matches list regardless of series visibility; rows inside hidden
    // series stay reachable (jump to source) but are dimmed, since their
    // canvas node is not drawn.
    function renderSearchResults() {
        const preview = getPreview();
        if (!searchResults) {
            return;
        }
        if (searchMatches.length === 0) {
            searchResults.replaceChildren();
            searchResults.classList.remove('visible');
            return;
        }
        const fragment = document.createDocumentFragment();
        searchMatches.forEach((nodeIndex, rank) => {
            const node = preview.nodes[nodeIndex];
            const row = document.createElement('button');
            row.type = 'button';
            row.className = 'search-result';
            if (!isTreeVisible(node.tree)) {
                row.classList.add('hidden-series');
            }
            row.title = node.titleKey || node.id;
            row.setAttribute('role', 'listitem');
            row.dataset.rank = String(rank);
            const primary = document.createElement('span');
            primary.className = 'search-result-title';
            primary.textContent = plainTitle(node) || node.id;
            const secondary = document.createElement('span');
            secondary.className = 'search-result-series';
            secondary.textContent = `${treeIds[node.tree]}${isTreeVisible(node.tree) ? '' : t('seriesHiddenSuffix')}`;
            row.append(primary, secondary);
            fragment.appendChild(row);
        });
        searchResults.replaceChildren(fragment);
        searchResults.classList.add('visible');
    }

    function highlightSearchSelection() {
        if (!searchResults) {
            return;
        }
        let selectedRow = null;
        searchResults.querySelectorAll('button[data-rank]').forEach((row) => {
            const isSelected = Number(row.dataset.rank) === searchSelected;
            row.classList.toggle('selected', isSelected);
            if (isSelected) {
                selectedRow = row;
            }
        });
        selectedRow?.scrollIntoView({ block: 'nearest' });
    }

    // Jump to the result's source definition; when its series is on the
    // canvas, also center the view on the node and show the hover ring.
    function openSearchResult(rank) {
        const preview = getPreview();
        if (rank < 0 || rank >= searchMatches.length || !preview) {
            return;
        }
        const nodeIndex = searchMatches[rank];
        const node = preview.nodes[nodeIndex];
        postJump({ kind: 'node', node, index: nodeIndex });
        if (isTreeVisible(node.tree)) {
            centerMission(nodeIndex);
        }
    }

    searchInput?.addEventListener('input', runSearch);

    // mousedown rather than click so the input never loses focus mid-pick.
    searchResults?.addEventListener('mousedown', (event) => {
        const row = event.target.closest?.('button[data-rank]');
        if (row) {
            event.preventDefault();
            openSearchResult(Number(row.dataset.rank));
        }
    });

    searchInput?.addEventListener('keydown', (event) => {
        if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
            if (searchMatches.length === 0) {
                return;
            }
            event.preventDefault();
            const step = event.key === 'ArrowDown' ? 1 : -1;
            searchSelected = (searchSelected + step + searchMatches.length) % searchMatches.length;
            highlightSearchSelection();
        } else if (event.key === 'Enter') {
            if (searchMatches.length > 0) {
                event.preventDefault();
                openSearchResult(searchSelected >= 0 ? searchSelected : 0);
            }
        } else if (event.key === 'Escape') {
            event.preventDefault();
            if (searchInput) {
                searchInput.value = '';
            }
            runSearch();
        }
    });

    // --- series visibility panel -------------------------------------------

    function updateSeriesSummary() {
        if (!seriesSummary) {
            return;
        }
        const total = treeIds.filter(Boolean).length;
        seriesSummary.textContent = total > 0
            ? t('seriesCount', total - hiddenTreeIds.size, total)
            : t('series');
    }

    // World-space x of the grid origin (geometry::ORIGIN.0), used to derive a
    // column's slot number from a series label's x position.
    const ORIGIN_X = 16;

    // Groups series by column — identical label x means the same slot column,
    // sorted left to right; within a column the stacking order (y) is kept.
    // The panel is a horizontal mirror of the canvas layout.
    function seriesColumns() {
        const preview = getPreview();
        const byX = new Map();
        for (const group of preview.groups) {
            let column = byX.get(group.x);
            if (!column) {
                column = {
                    x: group.x,
                    slot: Math.round((group.x - ORIGIN_X) / nodeWidth) + 1,
                    groups: [],
                };
                byX.set(group.x, column);
            }
            column.groups.push(group);
        }
        const columns = [...byX.values()].sort((a, b) => a.x - b.x);
        for (const column of columns) {
            column.groups.sort((a, b) => a.y - b.y);
        }
        return columns;
    }

    function renderSeriesList() {
        const preview = getPreview();
        if (!seriesEntries) {
            return;
        }
        if (!preview) {
            seriesEntries.replaceChildren();
            updateSeriesSummary();
            return;
        }
        const fragment = document.createDocumentFragment();
        for (const column of seriesColumns()) {
            const block = document.createElement('div');
            block.className = 'series-column';
            block.setAttribute('role', 'group');
            block.setAttribute('aria-label', t('slot', column.slot));
            const header = document.createElement('div');
            header.className = 'series-column-slot';
            header.textContent = t('slot', column.slot);
            block.append(header);
            for (const group of column.groups) {
                const row = document.createElement('label');
                row.className = 'series-entry';
                row.setAttribute('role', 'listitem');
                const box = document.createElement('input');
                box.type = 'checkbox';
                box.checked = isTreeVisible(group.tree);
                box.dataset.treeId = group.label;
                const text = document.createElement('span');
                text.textContent = group.label;
                row.append(box, text);
                block.appendChild(row);
            }
            fragment.appendChild(block);
        }
        seriesEntries.replaceChildren(fragment);
        updateSeriesSummary();
    }

    function applySeriesVisibility() {
        if (lastDocumentUri !== null) {
            hiddenByDocument.set(lastDocumentUri, hiddenTreeIds);
        }
        updateSeriesSummary();
        scheduleDraw();
        renderSearchResults();
        renderSummary();
    }

    seriesEntries?.addEventListener('change', (event) => {
        const box = event.target;
        if (!(box instanceof HTMLInputElement) || box.type !== 'checkbox' || !box.dataset.treeId) {
            return;
        }
        if (box.checked) {
            hiddenTreeIds.delete(box.dataset.treeId);
        } else {
            hiddenTreeIds.add(box.dataset.treeId);
        }
        applySeriesVisibility();
    });

    function setAllSeriesVisible(visible) {
        hiddenTreeIds = visible ? new Set() : new Set(treeIds.filter(Boolean));
        applySeriesVisibility();
        renderSeriesList();
    }

    document.getElementById('series-all')?.addEventListener('click', () => setAllSeriesVisible(true));
    document.getElementById('series-none')?.addEventListener('click', () => setAllSeriesVisible(false));

    function revealTree(tree) {
        hiddenTreeIds.delete(treeIds[tree]);
    }

    function savedVisibility() {
        return [...hiddenByDocument].map(([uri, ids]) => [uri, [...ids]]);
    }

    return { syncSeriesState, isTreeVisible, revealTree, savedVisibility, runSearch, renderSeriesList };
};
