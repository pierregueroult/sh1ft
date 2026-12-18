import { rooms } from './rooms.js';
const grid = document.getElementById('grid');
for (const room of rooms) {
  const card = document.createElement('article');
  card.className = 'card';
  card.innerHTML = `<strong>${room.name}</strong><span>${room.beds} beds, ${room.view}</span>`
    + (room.tag ? `<span class="tag">${room.tag}</span>` : '');
  grid.append(card);
}
window.__moduleLoaded = rooms.length;
