export function setupDragAndDrop(boardContainer, state, onActionToast) {
  let draggedCardId = null;
  let draggedColumnId = null;
  let placeholder = null;

  boardContainer.addEventListener('dragstart', (e) => {
    const cardEl = e.target.closest('.kanban-card');
    const colHeaderEl = e.target.closest('.column-header');

    if (cardEl) {
      draggedCardId = cardEl.dataset.cardId;
      draggedColumnId = null;
      cardEl.classList.add('dragging');
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', draggedCardId);

      placeholder = document.createElement('div');
      placeholder.className = 'kanban-card drag-placeholder';
      return;
    }

    if (colHeaderEl) {
      const colEl = colHeaderEl.closest('.kanban-column');
      draggedColumnId = colEl.dataset.columnId;
      draggedCardId = null;
      colEl.classList.add('dragging');
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', draggedColumnId);
    }
  });

  boardContainer.addEventListener('dragend', (e) => {
    if (placeholder && placeholder.parentNode) {
      placeholder.parentNode.removeChild(placeholder);
    }
    placeholder = null;

    document.querySelectorAll('.dragging').forEach((el) => el.classList.remove('dragging'));
    document.querySelectorAll('.drag-over').forEach((el) => el.classList.remove('drag-over'));
    draggedCardId = null;
    draggedColumnId = null;
  });

  boardContainer.addEventListener('dragover', (e) => {
    e.preventDefault();

    if (draggedColumnId) {
      const targetCol = e.target.closest('.kanban-column');
      if (targetCol && targetCol.dataset.columnId !== draggedColumnId) {
        const bounding = targetCol.getBoundingClientRect();
        const offset = e.clientX - bounding.left;
        if (offset > bounding.width / 2) {
          targetCol.after(document.querySelector(`[data-column-id="${draggedColumnId}"]`));
        } else {
          targetCol.before(document.querySelector(`[data-column-id="${draggedColumnId}"]`));
        }
      }
      return;
    }

    if (draggedCardId) {
      const cardsList = e.target.closest('.column-cards-list');
      if (!cardsList) return;

      const afterElement = getDragAfterElement(cardsList, e.clientY);
      if (afterElement == null) {
        cardsList.appendChild(placeholder);
      } else {
        cardsList.insertBefore(placeholder, afterElement);
      }
    }
  });

  boardContainer.addEventListener('drop', (e) => {
    e.preventDefault();

    if (draggedColumnId) {
      const allCols = Array.from(boardContainer.querySelectorAll('.kanban-column'));
      const newOrder = allCols.map((c) => c.dataset.columnId);
      state.reorderColumns(newOrder);
      onActionToast('Column order updated');
      return;
    }

    if (draggedCardId && placeholder && placeholder.parentNode) {
      const targetList = placeholder.parentNode;
      const targetColId = targetList.dataset.columnId;

      const itemsInList = Array.from(targetList.children).filter(
        (el) => el.classList.contains('kanban-card') && !el.classList.contains('dragging')
      );
      const newIndex = itemsInList.indexOf(placeholder);

      state.reorderCard(draggedCardId, targetColId, newIndex >= 0 ? newIndex : itemsInList.length);
      onActionToast('Card moved successfully');
    }
  });
}

function getDragAfterElement(container, y) {
  const draggableElements = [
    ...container.querySelectorAll('.kanban-card:not(.dragging):not(.drag-placeholder)')
  ];

  return draggableElements.reduce(
    (closest, child) => {
      const box = child.getBoundingClientRect();
      const offset = y - box.top - box.height / 2;
      if (offset < 0 && offset > closest.offset) {
        return { offset: offset, element: child };
      } else {
        return closest;
      }
    },
    { offset: Number.NEGATIVE_INFINITY }
  ).element;
}