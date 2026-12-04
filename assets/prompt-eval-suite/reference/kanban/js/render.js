import { AVAILABLE_LABELS } from './storage.js';

export function renderBoard(state, container, handlers) {
  container.innerHTML = '';

  const columns = [...state.data.columns].sort((a, b) => a.order - b.order);
  const filteredCards = state.getFilteredCards();

  if (columns.length === 0) {
    container.innerHTML = `
      <div class="board-empty-state">
        <h3>No columns on the board yet</h3>
        <p>Click "+ Add Column" above to create your first column</p>
      </div>
    `;
    return;
  }

  columns.forEach((col) => {
    const colElement = document.createElement('div');
    colElement.className = 'kanban-column';
    colElement.dataset.columnId = col.id;

    const colCards = filteredCards
      .filter((c) => c.columnId === col.id)
      .sort((a, b) => a.order - b.order);

    const isDoneColumn = col.title.trim().toLowerCase() === 'done';

    const header = document.createElement('div');
    header.className = 'column-header';
    header.draggable = true;
    header.innerHTML = `
      <div class="column-title-wrap">
        <span class="column-title" title="Click to edit column name">${escapeHtml(col.title)}</span>
        <span class="column-badge">${colCards.length}</span>
      </div>
      <div class="column-actions">
        <button class="btn-icon btn-rename-col" title="Rename">✏️</button>
        <button class="btn-icon btn-delete-col" title="Delete column">🗑️</button>
      </div>
    `;

    const cardsList = document.createElement('div');
    cardsList.className = 'column-cards-list';
    cardsList.dataset.columnId = col.id;

    if (colCards.length === 0) {
      const emptyMsg = document.createElement('div');
      emptyMsg.className = 'column-empty-placeholder';
      emptyMsg.textContent = state.filters.search || state.filters.label || state.filters.assignee
        ? 'No cards match the current filters'
        : 'No cards in this column';
      cardsList.appendChild(emptyMsg);
    } else {
      colCards.forEach((card) => {
        cardsList.appendChild(createCardElement(card, isDoneColumn, handlers));
      });
    }

    const footer = document.createElement('div');
    footer.className = 'column-footer';
    footer.innerHTML = `<button class="btn btn-add-card">+ Add Card</button>`;

    header.querySelector('.column-title').addEventListener('click', () => {
      promptRenameColumn(col, handlers.onRenameColumn);
    });
    header.querySelector('.btn-rename-col').addEventListener('click', () => {
      promptRenameColumn(col, handlers.onRenameColumn);
    });
    header.querySelector('.btn-delete-col').addEventListener('click', () => {
      handlers.onDeleteColumn(col.id);
    });
    footer.querySelector('.btn-add-card').addEventListener('click', () => {
      handlers.onOpenAddCardModal(col.id);
    });

    colElement.appendChild(header);
    colElement.appendChild(cardsList);
    colElement.appendChild(footer);
    container.appendChild(colElement);
  });
}

function createCardElement(card, isDoneColumn, handlers) {
  const cardEl = document.createElement('div');
  cardEl.className = 'kanban-card';
  cardEl.draggable = true;
  cardEl.dataset.cardId = card.id;

  const labelsHtml = card.labels
    .map((lblId) => {
      const found = AVAILABLE_LABELS.find((l) => l.id === lblId);
      if (!found) return '';
      return `<span class="card-label-tag" style="background-color: ${found.color};">${found.text}</span>`;
    })
    .join('');

  const doneIndicator = isDoneColumn ? `<span class="card-done-badge" title="Task complete">✔</span>` : '';

  const assigneeHtml = card.assignee
    ? `<span class="card-assignee">👤 ${escapeHtml(card.assignee)}</span>`
    : `<span></span>`;

  cardEl.innerHTML = `
    <div class="card-labels">${labelsHtml}</div>
    <div class="card-title-row">
      <div class="card-title">${escapeHtml(card.title)}</div>
      ${doneIndicator}
    </div>
    ${card.description ? `<div class="card-description">${escapeHtml(card.description)}</div>` : ''}
    <div class="card-meta">
      ${assigneeHtml}
      <div class="card-actions-menu">
        <button class="btn-icon btn-sm btn-edit-card" title="Edit card">✏️</button>
        <button class="btn-icon btn-sm btn-archive-card" title="Move to archive">📦</button>
      </div>
    </div>
  `;

  cardEl.querySelector('.btn-edit-card').addEventListener('click', (e) => {
    e.stopPropagation();
    handlers.onOpenEditCardModal(card);
  });
  cardEl.querySelector('.btn-archive-card').addEventListener('click', (e) => {
    e.stopPropagation();
    handlers.onArchiveCard(card.id);
  });

  return cardEl;
}

function promptRenameColumn(column, onRename) {
  const currentTitle = column.title;
  const newTitle = prompt('Rename column:', currentTitle);
  if (newTitle !== null && newTitle.trim() && newTitle.trim() !== currentTitle) {
    onRename(column.id, newTitle.trim());
  }
}

export function updateFilterDropdowns(state, labelSelect, assigneeSelect) {
  const currentLabel = labelSelect.value;
  labelSelect.innerHTML = `<option value="">All Labels</option>`;
  AVAILABLE_LABELS.forEach((l) => {
    const opt = document.createElement('option');
    opt.value = l.id;
    opt.textContent = l.text;
    if (currentLabel === l.id) opt.selected = true;
    labelSelect.appendChild(opt);
  });

  const currentAssignee = assigneeSelect.value;
  const assignees = new Set();
  state.data.cards.forEach((c) => {
    if (c.assignee && c.assignee.trim()) {
      assignees.add(c.assignee.trim());
    }
  });

  assigneeSelect.innerHTML = `<option value="">All Assignees</option>`;
  Array.from(assignees).sort().forEach((name) => {
    const opt = document.createElement('option');
    opt.value = name;
    opt.textContent = name;
    if (currentAssignee === name) opt.selected = true;
    assigneeSelect.appendChild(opt);
  });
}

function escapeHtml(text) {
  const div = document.createElement('div');
  div.textContent = text;
  return div.innerHTML;
}