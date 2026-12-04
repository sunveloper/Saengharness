import { loadBoardData, saveBoardData, loadTheme, saveTheme } from './storage.js';

class BoardState {
  constructor() {
    this.data = loadBoardData();
    this.theme = loadTheme();
    this.filters = {
      search: '',
      label: '',
      assignee: ''
    };
    this.subscribers = [];
  }

  subscribe(callback) {
    this.subscribers.push(callback);
  }

  notify() {
    saveBoardData(this.data);
    this.subscribers.forEach((cb) => cb(this));
  }

  addColumn(title) {
    const newCol = {
      id: 'col-' + Date.now(),
      title: title.trim(),
      order: this.data.columns.length
    };
    this.data.columns.push(newCol);
    this.notify();
    return newCol;
  }

  renameColumn(columnId, newTitle) {
    const col = this.data.columns.find((c) => c.id === columnId);
    if (col && newTitle.trim()) {
      col.title = newTitle.trim();
      this.notify();
    }
  }

  reorderColumns(newColumnIdsOrder) {
    this.data.columns.forEach((col) => {
      const newOrder = newColumnIdsOrder.indexOf(col.id);
      if (newOrder !== -1) col.order = newOrder;
    });
    this.data.columns.sort((a, b) => a.order - b.order);
    this.notify();
  }

  deleteColumn(columnId, archiveCards = true) {
    const cardsInCol = this.data.cards.filter((c) => c.columnId === columnId);
    if (archiveCards) {
      cardsInCol.forEach((card) => {
        this.data.archive.push({ ...card, archivedAt: Date.now() });
      });
    }
    this.data.cards = this.data.cards.filter((c) => c.columnId !== columnId);
    this.data.columns = this.data.columns.filter((c) => c.id !== columnId);
    this.data.columns.forEach((col, idx) => {
      col.order = idx;
    });
    this.notify();
  }

  addCard({ columnId, title, description, labels, assignee }) {
    const cardsInCol = this.data.cards.filter((c) => c.columnId === columnId);
    const newCard = {
      id: 'card-' + Date.now(),
      columnId,
      title: title.trim(),
      description: description.trim(),
      labels: labels || [],
      assignee: assignee.trim(),
      order: cardsInCol.length,
      createdAt: Date.now()
    };
    this.data.cards.push(newCard);
    this.notify();
    return newCard;
  }

  updateCard(cardId, { title, description, labels, assignee }) {
    const card = this.data.cards.find((c) => c.id === cardId);
    if (card) {
      card.title = title.trim();
      card.description = description.trim();
      card.labels = labels;
      card.assignee = assignee.trim();
      this.notify();
    }
  }

  archiveCard(cardId) {
    const cardIdx = this.data.cards.findIndex((c) => c.id === cardId);
    if (cardIdx !== -1) {
      const [card] = this.data.cards.splice(cardIdx, 1);
      this.data.archive.push({ ...card, archivedAt: Date.now() });
      this.notify();
    }
  }

  restoreCard(cardId, targetColumnId = null) {
    const archIdx = this.data.archive.findIndex((c) => c.id === cardId);
    if (archIdx !== -1) {
      const [card] = this.data.archive.splice(archIdx, 1);
      let colId = targetColumnId || card.columnId;
      const colExists = this.data.columns.some((c) => c.id === colId);
      if (!colExists) {
        colId = this.data.columns.length > 0 ? this.data.columns[0].id : null;
      }
      if (colId) {
        card.columnId = colId;
        const currentCards = this.data.cards.filter((c) => c.columnId === colId);
        card.order = currentCards.length;
        delete card.archivedAt;
        this.data.cards.push(card);
      }
      this.notify();
    }
  }

  permanentlyDeleteArchived(cardId) {
    this.data.archive = this.data.archive.filter((c) => c.id !== cardId);
    this.notify();
  }

  clearArchive() {
    this.data.archive = [];
    this.notify();
  }

  reorderCard(cardId, targetColumnId, newIndex) {
    const card = this.data.cards.find((c) => c.id === cardId);
    if (!card) return;

    const sourceColId = card.columnId;
    card.columnId = targetColumnId;

    let destCards = this.data.cards
      .filter((c) => c.columnId === targetColumnId && c.id !== cardId)
      .sort((a, b) => a.order - b.order);

    destCards.splice(newIndex, 0, card);

    destCards.forEach((c, idx) => {
      c.order = idx;
    });

    if (sourceColId !== targetColumnId) {
      let srcCards = this.data.cards
        .filter((c) => c.columnId === sourceColId && c.id !== cardId)
        .sort((a, b) => a.order - b.order);
      srcCards.forEach((c, idx) => {
        c.order = idx;
      });
    }

    this.notify();
  }

  setFilter(key, value) {
    this.filters[key] = value;
    this.notify();
  }

  clearFilters() {
    this.filters = { search: '', label: '', assignee: '' };
    this.notify();
  }

  getFilteredCards() {
    const { search, label, assignee } = this.filters;
    const term = search.toLowerCase().trim();

    return this.data.cards.filter((card) => {
      const matchSearch =
        !term ||
        card.title.toLowerCase().includes(term) ||
        card.description.toLowerCase().includes(term);

      const matchLabel = !label || card.labels.includes(label);

      const matchAssignee =
        !assignee || card.assignee.toLowerCase() === assignee.toLowerCase();

      return matchSearch && matchLabel && matchAssignee;
    });
  }

  toggleTheme() {
    this.theme = this.theme === 'light' ? 'dark' : 'light';
    saveTheme(this.theme);
    return this.theme;
  }
}

export const state = new BoardState();