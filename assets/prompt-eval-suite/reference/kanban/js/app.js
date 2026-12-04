import { state } from './state.js';
import { renderBoard, updateFilterDropdowns } from './render.js';
import { setupDragAndDrop } from './dragdrop.js';
import { setupModals } from './modal.js';

function showToast(message) {
  const toastContainer = document.getElementById('toastContainer');
  const toast = document.createElement('div');
  toast.className = 'toast';
  toast.textContent = message;
  toastContainer.appendChild(toast);

  setTimeout(() => {
    toast.style.opacity = '0';
    toast.style.transition = 'opacity 0.3s ease';
    setTimeout(() => toast.remove(), 300);
  }, 2500);
}

document.addEventListener('DOMContentLoaded', () => {
  const boardContainer = document.getElementById('boardContainer');
  const addColumnBtn = document.getElementById('addColumnBtn');
  const themeToggleBtn = document.getElementById('themeToggleBtn');
  const searchInput = document.getElementById('searchInput');
  const filterLabel = document.getElementById('filterLabel');
  const filterAssignee = document.getElementById('filterAssignee');
  const clearFiltersBtn = document.getElementById('clearFiltersBtn');

  document.documentElement.setAttribute('data-theme', state.theme);
  themeToggleBtn.textContent = state.theme === 'dark' ? '☀️' : '🌙';

  themeToggleBtn.addEventListener('click', () => {
    const newTheme = state.toggleTheme();
    document.documentElement.setAttribute('data-theme', newTheme);
    themeToggleBtn.textContent = newTheme === 'dark' ? '☀️' : '🌙';
    showToast(`Switched to ${newTheme === 'dark' ? 'Dark' : 'Light'} mode`);
  });

  const modalControls = setupModals(state, showToast);

  const handlers = {
    onOpenAddCardModal: (columnId) => modalControls.openAddCardModal(columnId),
    onOpenEditCardModal: (card) => modalControls.openEditCardModal(card),
    onArchiveCard: (cardId) => {
      state.archiveCard(cardId);
      showToast('Card moved to archive');
    },
    onRenameColumn: (columnId, newTitle) => {
      state.renameColumn(columnId, newTitle);
      showToast('Column renamed successfully');
    },
    onDeleteColumn: (columnId) => modalControls.confirmDeleteColumn(columnId)
  };

  function renderAll() {
    renderBoard(state, boardContainer, handlers);
    updateFilterDropdowns(state, filterLabel, filterAssignee);
    modalControls.updateArchiveCount();
  }

  state.subscribe(() => {
    renderAll();
  });

  addColumnBtn.addEventListener('click', () => {
    const title = prompt('Enter new column name:');
    if (title && title.trim()) {
      state.addColumn(title);
      showToast('New column added successfully');
    }
  });

  searchInput.addEventListener('input', (e) => {
    state.setFilter('search', e.target.value);
  });

  filterLabel.addEventListener('change', (e) => {
    state.setFilter('label', e.target.value);
  });

  filterAssignee.addEventListener('change', (e) => {
    state.setFilter('assignee', e.target.value);
  });

  clearFiltersBtn.addEventListener('click', () => {
    searchInput.value = '';
    filterLabel.value = '';
    filterAssignee.value = '';
    state.clearFilters();
    showToast('All filters cleared');
  });

  setupDragAndDrop(boardContainer, state, showToast);

  renderAll();
});