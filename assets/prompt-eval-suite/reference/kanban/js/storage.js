const STORAGE_KEYS = {
  BOARD_DATA: 'kanban_board_data_v1',
  THEME: 'kanban_theme_preference',
};

export const AVAILABLE_LABELS = [
  { id: 'bug', text: 'Bug', color: '#ef4444' },
  { id: 'feature', text: 'Feature', color: '#3b82f6' },
  { id: 'design', text: 'Design', color: '#8b5cf6' },
  { id: 'urgent', text: 'Urgent', color: '#f59e0b' },
  { id: 'docs', text: 'Docs', color: '#10b981' }
];

export function getDefaultBoardData() {
  return {
    columns: [
      { id: 'col-todo', title: 'To Do', order: 0 },
      { id: 'col-inprogress', title: 'In Progress', order: 1 },
      { id: 'col-done', title: 'Done', order: 2 }
    ],
    cards: [
      {
        id: 'card-1',
        columnId: 'col-todo',
        title: 'Design the system architecture',
        description: 'Split components and data flow into Vanilla Modules',
        labels: ['feature', 'design'],
        assignee: 'Anong',
        order: 0,
        createdAt: Date.now()
      },
      {
        id: 'card-2',
        columnId: 'col-inprogress',
        title: 'Test the drag and drop system',
        description: 'Support dragging across columns and reordering within the same column',
        labels: ['feature', 'urgent'],
        assignee: 'Somchai',
        order: 0,
        createdAt: Date.now()
      },
      {
        id: 'card-3',
        columnId: 'col-done',
        title: 'Prepare the project scaffolding',
        description: 'Create the HTML, CSS, and JS files',
        labels: ['docs'],
        assignee: 'Somchai',
        order: 0,
        createdAt: Date.now()
      }
    ],
    archive: []
  };
}

export function loadBoardData() {
  try {
    const raw = localStorage.getItem(STORAGE_KEYS.BOARD_DATA);
    if (!raw) return getDefaultBoardData();
    const data = JSON.parse(raw);
    if (!data.columns || !data.cards || !data.archive) {
      return getDefaultBoardData();
    }
    return data;
  } catch (err) {
    console.error('Failed to read board data from LocalStorage:', err);
    return getDefaultBoardData();
  }
}

export function saveBoardData(data) {
  try {
    localStorage.setItem(STORAGE_KEYS.BOARD_DATA, JSON.stringify(data));
  } catch (err) {
    console.error('Failed to save board data to LocalStorage:', err);
  }
}

export function loadTheme() {
  return localStorage.getItem(STORAGE_KEYS.THEME) || 'light';
}

export function saveTheme(theme) {
  localStorage.setItem(STORAGE_KEYS.THEME, theme);
}