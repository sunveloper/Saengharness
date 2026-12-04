import { AVAILABLE_LABELS } from './storage.js';

export function setupModals(state, onToast) {
  const cardModalOverlay = document.getElementById('cardModalOverlay');
  const cardForm = document.getElementById('cardForm');
  const cardModalTitle = document.getElementById('cardModalTitle');
  const cardIdInput = document.getElementById('cardIdInput');
  const cardColumnIdInput = document.getElementById('cardColumnIdInput');
  const cardTitleInput = document.getElementById('cardTitleInput');
  const cardDescInput = document.getElementById('cardDescInput');
  const cardAssigneeInput = document.getElementById('cardAssigneeInput');
  const labelsSelector = document.getElementById('labelsSelector');
  const closeCardModalBtn = document.getElementById('closeCardModalBtn');
  const cancelCardModalBtn = document.getElementById('cancelCardModalBtn');

  const deleteColOverlay = document.getElementById('deleteColumnModalOverlay');
  const closeDeleteColModalBtn = document.getElementById('closeDeleteColModalBtn');
  const cancelDeleteColBtn = document.getElementById('cancelDeleteColBtn');
  const archiveCardsAndDeleteColBtn = document.getElementById('archiveCardsAndDeleteColBtn');
  const forceDeleteColBtn = document.getElementById('forceDeleteColBtn');
  const deleteColumnPromptText = document.getElementById('deleteColumnPromptText');

  const archiveModalOverlay = document.getElementById('archiveModalOverlay');
  const openArchiveBtn = document.getElementById('openArchiveBtn');
  const closeArchiveModalBtn = document.getElementById('closeArchiveModalBtn');
  const doneArchiveModalBtn = document.getElementById('doneArchiveModalBtn');
  const clearAllArchiveBtn = document.getElementById('clearAllArchiveBtn');
  const archiveListContainer = document.getElementById('archiveListContainer');
  const archiveCountBadge = document.getElementById('archiveCount');

  let pendingDeleteColumnId = null;

  function renderLabelCheckboxes(selected = []) {
    labelsSelector.innerHTML = '';
    AVAILABLE_LABELS.forEach((lbl) => {
      const labelItem = document.createElement('label');
      labelItem.className = 'label-option';
      labelItem.style.backgroundColor = lbl.color + '22';
      labelItem.style.borderColor = lbl.color;

      const chk = document.createElement('input');
      chk.type = 'checkbox';
      chk.value = lbl.id;
      chk.checked = selected.includes(lbl.id);

      const span = document.createElement('span');
      span.textContent = lbl.text;
      span.style.color = lbl.color;
      span.style.fontWeight = 'bold';

      labelItem.appendChild(chk);
      labelItem.appendChild(span);
      labelsSelector.appendChild(labelItem);
    });
  }

  function openAddCardModal(columnId) {
    cardForm.reset();
    cardIdInput.value = '';
    cardColumnIdInput.value = columnId;
    cardModalTitle.textContent = 'Add New Card';
    renderLabelCheckboxes([]);
    cardModalOverlay.classList.remove('hidden');
    cardTitleInput.focus();
  }

  function openEditCardModal(card) {
    cardForm.reset();
    cardIdInput.value = card.id;
    cardColumnIdInput.value = card.columnId;
    cardModalTitle.textContent = 'Edit Card';
    cardTitleInput.value = card.title;
    cardDescInput.value = card.description;
    cardAssigneeInput.value = card.assignee;
    renderLabelCheckboxes(card.labels);
    cardModalOverlay.classList.remove('hidden');
    cardTitleInput.focus();
  }

  function closeCardModal() {
    cardModalOverlay.classList.add('hidden');
  }

  closeCardModalBtn.addEventListener('click', closeCardModal);
  cancelCardModalBtn.addEventListener('click', closeCardModal);

  cardForm.addEventListener('submit', (e) => {
    e.preventDefault();
    const title = cardTitleInput.value.trim();
    if (!title) return;

    const selectedLabels = Array.from(
      labelsSelector.querySelectorAll('input[type="checkbox"]:checked')
    ).map((cb) => cb.value);

    const cardData = {
      title,
      description: cardDescInput.value,
      labels: selectedLabels,
      assignee: cardAssigneeInput.value
    };

    if (cardIdInput.value) {
      state.updateCard(cardIdInput.value, cardData);
      onToast('Card updated successfully');
    } else {
      state.addCard({
        columnId: cardColumnIdInput.value,
        ...cardData
      });
      onToast('New card created successfully');
    }

    closeCardModal();
  });

  function confirmDeleteColumn(columnId) {
    const col = state.data.columns.find((c) => c.id === columnId);
    if (!col) return;

    const cardsInCol = state.data.cards.filter((c) => c.columnId === columnId);
    if (cardsInCol.length === 0) {
      if (confirm(`Do you want to delete the column "${col.title}"?`)) {
        state.deleteColumn(columnId, false);
        onToast('Column deleted successfully');
      }
      return;
    }

    pendingDeleteColumnId = columnId;
    deleteColumnPromptText.textContent = `Column "${col.title}" has ${cardsInCol.length} card(s) in it. Do you want to move them to the archive or delete everything?`;
    deleteColOverlay.classList.remove('hidden');
  }

  function closeDeleteColModal() {
    deleteColOverlay.classList.add('hidden');
    pendingDeleteColumnId = null;
  }

  closeDeleteColModalBtn.addEventListener('click', closeDeleteColModal);
  cancelDeleteColBtn.addEventListener('click', closeDeleteColModal);

  archiveCardsAndDeleteColBtn.addEventListener('click', () => {
    if (pendingDeleteColumnId) {
      state.deleteColumn(pendingDeleteColumnId, true);
      onToast('Cards moved to archive and column deleted');
      closeDeleteColModal();
    }
  });

  forceDeleteColBtn.addEventListener('click', () => {
    if (pendingDeleteColumnId) {
      state.deleteColumn(pendingDeleteColumnId, false);
      onToast('Column and all cards deleted');
      closeDeleteColModal();
    }
  });

  function updateArchiveCount() {
    archiveCountBadge.textContent = state.data.archive.length;
  }

  function renderArchiveList() {
    archiveListContainer.innerHTML = '';
    const items = state.data.archive;

    if (items.length === 0) {
      archiveListContainer.innerHTML = `<p style="text-align: center; color: var(--text-muted); padding: 2rem;">No archived cards</p>`;
      return;
    }

    items.forEach((card) => {
      const itemEl = document.createElement('div');
      itemEl.className = 'archive-item';
      itemEl.innerHTML = `
        <div class="archive-item-info">
          <div class="archive-item-title">${escapeHtml(card.title)}</div>
          <div class="archive-item-meta">
            ${card.assignee ? `Assignee: ${escapeHtml(card.assignee)} | ` : ''}
            Archived on: ${new Date(card.archivedAt || Date.now()).toLocaleDateString('th-TH')}
          </div>
        </div>
        <div class="archive-item-actions">
          <button class="btn btn-secondary btn-sm btn-restore-card">Restore</button>
          <button class="btn btn-danger btn-sm btn-perm-delete">Delete Permanently</button>
        </div>
      `;

      itemEl.querySelector('.btn-restore-card').addEventListener('click', () => {
        state.restoreCard(card.id);
        onToast('Card restored to the board successfully');
        renderArchiveList();
      });

      itemEl.querySelector('.btn-perm-delete').addEventListener('click', () => {
        if (confirm(`Do you want to permanently delete the card "${card.title}"?`)) {
          state.permanentlyDeleteArchived(card.id);
          onToast('Card permanently deleted');
          renderArchiveList();
        }
      });

      archiveListContainer.appendChild(itemEl);
    });
  }

  openArchiveBtn.addEventListener('click', () => {
    renderArchiveList();
    archiveModalOverlay.classList.remove('hidden');
  });

  closeArchiveModalBtn.addEventListener('click', () => archiveModalOverlay.classList.add('hidden'));
  doneArchiveModalBtn.addEventListener('click', () => archiveModalOverlay.classList.add('hidden'));

  clearAllArchiveBtn.addEventListener('click', () => {
    if (state.data.archive.length === 0) return;
    if (confirm('Do you want to permanently delete everything in the archive? This cannot be undone.')) {
      state.clearArchive();
      renderArchiveList();
      onToast('Archive cleared successfully');
    }
  });

  [cardModalOverlay, deleteColOverlay, archiveModalOverlay].forEach((overlay) => {
    overlay.addEventListener('click', (e) => {
      if (e.target === overlay) overlay.classList.add('hidden');
    });
  });

  return {
    openAddCardModal,
    openEditCardModal,
    confirmDeleteColumn,
    updateArchiveCount
  };
}

function escapeHtml(text) {
  const div = document.createElement('div');
  div.textContent = text;
  return div.innerHTML;
}