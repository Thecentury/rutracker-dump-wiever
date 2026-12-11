let db = null;

// Элементы UI
const searchInput = document.getElementById('searchInput');
const categoryCheckboxList = document.getElementById('categoryCheckboxList');
const categoryCountBadge = document.getElementById('categoryCountBadge');
const btnSelectAllCategories = document.getElementById('btnSelectAllCategories');
const btnClearCategories = document.getElementById('btnClearCategories');
const activeFiltersBar = document.getElementById('activeFiltersBar');
const subcategorySelect = document.getElementById('subcategorySelect');
const forumSelect = document.getElementById('forumSelect');
const limitSelect = document.getElementById('limitSelect');
const tableHeader = document.getElementById('tableHeader');
const tableBody = document.getElementById('tableBody');
const prevBtn = document.getElementById('prevBtn');
const nextBtn = document.getElementById('nextBtn');
const pageInfo = document.getElementById('pageInfo');
const btnBrowseDb = document.getElementById('btnBrowseDb');
const btnSearch = document.getElementById('btnSearch');

const btnAll = document.getElementById('btnAll');
const btnRecent = document.getElementById('btnRecent');
const btnLarge = document.getElementById('btnLarge');
const btnSmall = document.getElementById('btnSmall');
const btnToggleSettings = document.getElementById('btnToggleSettings');
const settingsDropdown = document.getElementById('settingsDropdown');

// Импорт методов Tauri (замена window.__TAURI__)
const { invoke } = window.__TAURI__.core;

// Состояние (State) приложения
let currentSearch = '';
let selectedCategories = []; // Массив code_category (сохраняется между запусками)
let allCategories = [];      // [{ code, name }, ...]
let browseCategoryName = ''; // Временный просмотр одной категории (не затирает selectedCategories)
let isBrowsingSingle = false; // Временный просмотр категории/подкатегории/форума
let currentSubcategory = '';
let currentForum = '';
let currentDetailSessionId = 0;
let currentPreset = 'all';
let currentLimit = 20;
let currentOffset = 0;
let totalRows = 0;
let currentSortBy = 'Дата';
let currentSortOrder = 'desc';

// Ссылка на топик форума вынесена в константу из .env
const forumBaseUrl = "https://rutracker.org";
const forumPageQuery = "/forum/viewtopic.php?t=";
// Склеиваем итоговую константу
const forumTopicLink = forumBaseUrl + forumPageQuery;

// Сохранение и загрузка выбранных категорий между запусками приложения
async function loadPersistedCategories() {
  try {
    const saved = await invoke("load_selected_categories");
    if (Array.isArray(saved)) {
      selectedCategories = saved.map(String).filter(Boolean);
      return;
    }
  } catch (err) {
    console.error("Ошибка загрузки сохраненных категорий:", err);
  }
  try {
    const fallback = JSON.parse(localStorage.getItem('infotor_selected_categories') || '[]');
    if (Array.isArray(fallback)) {
      selectedCategories = fallback.map(String).filter(Boolean);
    }
  } catch (_e) {}
}

async function persistSelectedCategories() {
  try {
    localStorage.setItem('infotor_selected_categories', JSON.stringify(selectedCategories));
  } catch (_e) {}
  try {
    await invoke("save_selected_categories", { categories: selectedCategories });
  } catch (err) {
    console.error("Ошибка сохранения категорий:", err);
  }
}

function getEffectiveCategoryCodes() {
  if (browseCategoryName) {
    const found = allCategories.find(c => c.name === browseCategoryName);
    return found ? [found.code] : [];
  }
  if (isBrowsingSingle) {
    return [];
  }
  return selectedCategories;
}

function updateCategoryCountBadge() {
  if (!categoryCountBadge) return;
  categoryCountBadge.textContent = selectedCategories.length > 0
    ? `(${selectedCategories.length})`
    : '(все)';
}

function renderCategoryCheckboxes() {
  if (!categoryCheckboxList) return;
  categoryCheckboxList.innerHTML = '';

  if (!allCategories || allCategories.length === 0) {
    const empty = document.createElement('span');
    empty.className = 'category-list-empty';
    empty.textContent = 'Нет категорий';
    categoryCheckboxList.appendChild(empty);
    updateCategoryCountBadge();
    return;
  }

  const selectedSet = new Set(selectedCategories);
  const fragment = document.createDocumentFragment();

  allCategories.forEach(cat => {
    const label = document.createElement('label');
    label.className = 'category-checkbox-item';

    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    checkbox.value = cat.code;
    checkbox.checked = selectedSet.has(cat.code);

    checkbox.addEventListener('change', async () => {
      if (checkbox.checked) {
        if (!selectedCategories.includes(cat.code)) {
          selectedCategories.push(cat.code);
        }
      } else {
        selectedCategories = selectedCategories.filter(c => c !== cat.code);
      }
      browseCategoryName = '';
      isBrowsingSingle = false;
      currentSubcategory = '';
      currentForum = '';
      currentOffset = 0;
      subcategorySelect.value = '';
      forumSelect.value = '';
      updateCategoryCountBadge();
      await persistSelectedCategories();
      await updateSubcategoriesList();
      await updateForumsList();
      await updateTable();
    });

    const text = document.createElement('span');
    text.textContent = cat.name;

    label.appendChild(checkbox);
    label.appendChild(text);
    fragment.appendChild(label);
  });

  categoryCheckboxList.appendChild(fragment);
  updateCategoryCountBadge();
}

function renderActiveFiltersBar() {
  if (!activeFiltersBar) return;
  activeFiltersBar.innerHTML = '';

  const chips = [];

  if (browseCategoryName) {
    chips.push({
      label: `📁 Категория: ${browseCategoryName}`,
      cls: 'filter-chip',
      onClear: async () => {
        browseCategoryName = '';
        isBrowsingSingle = false;
        currentSubcategory = '';
        currentForum = '';
        currentOffset = 0;
        subcategorySelect.value = '';
        forumSelect.value = '';
        await updateSubcategoriesList();
        await updateForumsList();
        await updateTable();
      }
    });
  } else if (!isBrowsingSingle && selectedCategories.length > 0) {
    const names = selectedCategories
      .map(code => {
        const found = allCategories.find(c => c.code === code);
        return found ? found.name : code;
      });
    const summary = names.length <= 2
      ? names.join(', ')
      : `${names.slice(0, 2).join(', ')} +${names.length - 2}`;
    chips.push({
      label: `🔍 Категории (${selectedCategories.length}): ${summary}`,
      cls: 'filter-chip',
      onClear: async () => {
        selectedCategories = [];
        currentSubcategory = '';
        currentForum = '';
        currentOffset = 0;
        subcategorySelect.value = '';
        forumSelect.value = '';
        renderCategoryCheckboxes();
        await persistSelectedCategories();
        await updateSubcategoriesList();
        await updateForumsList();
        await updateTable();
      }
    });
  }

  if (currentSubcategory) {
    chips.push({
      label: `🏷 Подкатегория: ${currentSubcategory}`,
      cls: 'filter-chip filter-chip-subcat',
      onClear: async () => {
        currentSubcategory = '';
        currentForum = '';
        if (!browseCategoryName) isBrowsingSingle = false;
        currentOffset = 0;
        subcategorySelect.value = '';
        forumSelect.value = '';
        await updateSubcategoriesList();
        await updateForumsList();
        await updateTable();
      }
    });
  }

  if (currentForum) {
    chips.push({
      label: `💬 Форум: ${currentForum}`,
      cls: 'filter-chip filter-chip-forum',
      onClear: async () => {
        currentForum = '';
        if (!browseCategoryName && !currentSubcategory) isBrowsingSingle = false;
        currentOffset = 0;
        forumSelect.value = '';
        await updateSubcategoriesList();
        await updateForumsList();
        await updateTable();
      }
    });
  }

  if (chips.length === 0) {
    activeFiltersBar.style.display = 'none';
    return;
  }

  chips.forEach(chip => {
    const el = document.createElement('span');
    el.className = chip.cls;

    const text = document.createElement('span');
    text.textContent = chip.label;

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'filter-chip-close';
    btn.textContent = '×';
    btn.title = 'Сбросить фильтр';
    btn.addEventListener('click', chip.onClear);

    el.appendChild(text);
    el.appendChild(btn);
    activeFiltersBar.appendChild(el);
  });

  activeFiltersBar.style.display = 'flex';
}

function resetSortToDateDesc() {
  currentSortBy = 'Дата';
  currentSortOrder = 'desc';
  tableHeader.innerHTML = '';
}

function returnToListView() {
  currentDetailSessionId++;
  document.getElementById('detailsViewContainer').style.display = 'none';
  document.getElementById('listViewContainer').style.display = 'flex';
}

// Быстрый просмотр всех раздач конкретной категории / подкатегории / форума (сортировка по дате DESC)
async function browseByCategory(categoryName) {
  if (!categoryName) return;
  returnToListView();
  currentSearch = '';
  searchInput.value = '';
  browseCategoryName = categoryName;
  isBrowsingSingle = true;
  currentSubcategory = '';
  currentForum = '';
  currentOffset = 0;
  subcategorySelect.value = '';
  forumSelect.value = '';
  resetSortToDateDesc();
  await updateSubcategoriesList();
  await updateForumsList();
  await updateTable();
}

async function browseBySubcategory(subcategoryName) {
  if (!subcategoryName) return;
  returnToListView();
  currentSearch = '';
  searchInput.value = '';
  browseCategoryName = '';
  isBrowsingSingle = true;
  currentSubcategory = subcategoryName;
  currentForum = '';
  currentOffset = 0;
  forumSelect.value = '';
  resetSortToDateDesc();
  await updateSubcategoriesList();
  subcategorySelect.value = subcategoryName;
  await updateForumsList();
  await updateTable();
}

async function browseByForum(forumName) {
  if (!forumName) return;
  returnToListView();
  currentSearch = '';
  searchInput.value = '';
  browseCategoryName = '';
  isBrowsingSingle = true;
  currentSubcategory = '';
  currentForum = forumName;
  currentOffset = 0;
  subcategorySelect.value = '';
  resetSortToDateDesc();
  await updateSubcategoriesList();
  await updateForumsList();
  forumSelect.value = forumName;
  await updateTable();
}

// Старт приложения: загружаем сохраненные категории и запрашиваем данные из DuckDB
async function startApplication() {
  await loadPersistedCategories();
  await updateTable();
  await updateSubcategoriesList();
  await updateForumsList();
}

// Функция вызова нативного диалога и запуска импорта
async function browseDatabaseFile() {
  const tableBody = document.getElementById('tableBody'); // Убедитесь, что элемент объявлен

  try {
    const selectedFile = await invoke("plugin:dialog|open", {
      options: {
        title: "Выберите исходный файл torrents.db (.db3) для импорта",
        filters: [{ name: "SQLite Database", extensions: ["db", "db3", "sqlite", "sqlite3"] }],
        multiple: false,
        directory: false
      }
    });

    if (selectedFile) {
      // Отображаем шаблон загрузки со спиннером
      const loadingTemplate = document.getElementById('importLoadingTemplate');
      const loadingClone = loadingTemplate.content.cloneNode(true);

      tableBody.innerHTML = ''; // Очищаем таблицу
      tableBody.appendChild(loadingClone); // Вставляем анимированный лоадер

      // Запускаем тяжелый процесс импорта в бэкенде
      const msg = await invoke("import_sqlite", { sqlitePath: selectedFile });
      alert(msg);

      // Сбрасываем пагинацию и обновляем интерфейс
      currentOffset = 0;
      await updateTable();
    }
  } catch (err) {
    // Отображаем шаблон ошибки в случае сбоя
    const errorTemplate = document.getElementById('importErrorTemplate');
    const errorClone = errorTemplate.content.cloneNode(true);

    // Безопасно пишем текст ошибки, защищаясь от XSS
    errorClone.querySelector('[data-field="error-text"]').textContent = err;
    tableBody.innerHTML = '';
    tableBody.appendChild(errorClone);
  }
}

// Запрос данных из DuckDB и перерисовка интерфейса с индикацией и сортировкой
async function updateTable() {
  // Блокируем интерфейс на время запроса
  searchInput.disabled = true;
  btnSearch.disabled = true;

  // шаблон поиска
  const searchingTemplate = document.getElementById('tableSearchingTemplate');
  const searchingClone = searchingTemplate.content.cloneNode(true);
  tableBody.innerHTML = '';
  tableBody.appendChild(searchingClone);

  try {
    const res = await invoke("get_data", {
      search: currentSearch,
      categories: isBrowsingSingle ? null : selectedCategories,
      categoryName: browseCategoryName || null,
      subcategory: currentSubcategory,
      forum: currentForum,
      preset: currentPreset,
      limit: currentLimit,
      offset: currentOffset,
      sortBy: currentSortBy,
      sortOrder: currentSortOrder
    });

    totalRows = res.total;
    // Заполнение списка категорий (если он пуст)
    if (allCategories.length === 0 && res.categories && res.categories.length > 0) {
      allCategories = res.categories;
      // Удаляем несуществующие коды из сохраненного выбора, если база сменилась
      const validCodes = new Set(allCategories.map(c => c.code));
      const filtered = selectedCategories.filter(c => validCodes.has(c));
      if (filtered.length !== selectedCategories.length) {
        selectedCategories = filtered;
        await persistSelectedCategories();
      }
      renderCategoryCheckboxes();
    }

    renderActiveFiltersBar();

    // Рендерим полученные строки торрентов
    renderTableWithGrouping(res.torrents);
    updateTablePagination();

  } catch (err) {
    // Отображаем шаблон ошибки в случае сбоя
    const errorTemplate = document.getElementById('tableDbErrorTemplate');
    const errorClone = errorTemplate.content.cloneNode(true);

    // Безопасно выводим текст ошибки через textContent
    errorClone.querySelector('[data-field="error-text"]').textContent = err;

    tableBody.innerHTML = '';
    tableBody.appendChild(errorClone);
  } finally {
    // Разблокируем интерфейс в любом случае
    searchInput.disabled = false;
    btnSearch.disabled = false;
    searchInput.focus();
  }
}

// Загрузка подкатегорий из DuckDB
async function updateSubcategoriesList() {
  const selectElement = document.getElementById('subcategorySelect');
  const template = document.getElementById('forumOptionTemplate');
  if (!selectElement || !template) return;

  try {
    const previousSelected = selectElement.value;
    selectElement.innerHTML = '<option value="">Все подкатегории</option>';

    const subcategories = await invoke("get_subcategories_by_category", {
      categories: getEffectiveCategoryCodes()
    });

    if (subcategories && subcategories.length > 0) {
      const fragment = document.createDocumentFragment();
      subcategories.forEach(subcatName => {
        const clone = template.content.cloneNode(true);
        const option = clone.querySelector('[data-field="forum-item"]');
        option.value = subcatName;
        option.textContent = subcatName;
        fragment.appendChild(clone);
      });
      selectElement.appendChild(fragment);
      selectElement.value = previousSelected;
    }
  } catch (err) {
    console.error("Ошибка обновления списка подкатегорий:", err);
  }
}

// Загрузка форумов из реальной БД через DuckDB
async function updateForumsList() {
  const selectElement = document.getElementById('forumSelect');
  const template = document.getElementById('forumOptionTemplate');

  if (!selectElement || !template) return;

  try {
    // Сохраняем текущий выбранный форум, чтобы он не сбрасывался при обновлении списка
    const previousSelectedForum = selectElement.value;

    selectElement.innerHTML = '<option value="">Все форумы</option>';

    // Вызываем новую быструю команду Rust
    const forums = await invoke("get_forums_by_category", {
      categories: getEffectiveCategoryCodes(),
      subcategory: currentSubcategory
    });

    if (forums && forums.length > 0) {
      const fragment = document.createDocumentFragment();

      forums.forEach(forumName => {
        const clone = template.content.cloneNode(true);
        const option = clone.querySelector('[data-field="forum-item"]');

        option.value = forumName;
        option.textContent = forumName;

        fragment.appendChild(clone);
      });

      selectElement.appendChild(fragment);

      // Возвращаем фокус на ранее выбранный форум, если он все еще есть в списке
      selectElement.value = previousSelectedForum;
    }
  } catch (err) {
    console.error("Ошибка обновления списка форумов:", err);
  }
}


// Отрисовка HTML строк таблицы (Чистые 4 колонки, без действий)
function renderTableWithGrouping(torrents) {
  // Обработка пустого результата через шаблон
  if (!torrents || torrents.length === 0) {
    const emptyTemplate = document.getElementById('tableEmptyTemplate');
    tableBody.innerHTML = '';
    tableBody.appendChild(emptyTemplate.content.cloneNode(true));
    return;
  }

  const visibleHeaders = ['Название торрента', 'Размер', 'Дата', 'Форум'];
  const columnClasses = ['col-title', 'col-size', 'col-date', 'col-forum'];

  // Отрисовка заголовков таблицы (остается на чистом DOM, так как структура динамическая)
  if (tableHeader.children.length === 0) {
    visibleHeaders.forEach((col, idx) => {
      const th = document.createElement('th');
      th.textContent = col;
      th.className = columnClasses[idx];
      th.textContent += (currentSortBy === col ? (currentSortOrder === 'asc' ? ' 🔼' : ' 🔽') : '');

      th.addEventListener('click', () => {
        currentSortOrder = (currentSortBy === col) ? (currentSortOrder === 'asc' ? 'desc' : 'asc') : 'asc';
        currentSortBy = col;
        tableHeader.innerHTML = '';
        updateTable();
      });
      tableHeader.appendChild(th);
    });
  }
  // Очищаем таблицу перед наполнением
  tableBody.innerHTML = '';

  const fragment = document.createDocumentFragment();
  const categoryTemplate = document.getElementById('tableCategoryGroupTemplate');
  const rowTemplate = document.getElementById('tableDataRowTemplate');

  let lastCategory = null;
  let dataRowIndex = 0; // Наш счетчик строк внутри текущей категории

  torrents.forEach(row => {
    const currentCategoryName = row.category || 'Без категории';

    // Рендеринг разделителя категории (кликабельный для просмотра категории по дате DESC)
    if (currentCategoryName !== lastCategory) {
      const catClone = categoryTemplate.content.cloneNode(true);
      const catCell = catClone.querySelector('[data-field="category-name"]');

      catCell.colSpan = visibleHeaders.length;
      catCell.textContent = '';
      const catLink = document.createElement('a');
      catLink.className = 'category-group-link';
      catLink.textContent = '📁 Категория: ' + currentCategoryName;
      catLink.title = 'Показать раздачи категории (сначала новые)';
      catLink.addEventListener('click', (e) => {
        e.preventDefault();
        if (row.category) browseByCategory(row.category);
      });
      catCell.appendChild(catLink);

      fragment.appendChild(catClone);
      lastCategory = currentCategoryName;

      // Теперь первая раздача в ЛЮБОЙ категории ВСЕГДА будет светлой (белой)
      dataRowIndex = 0;
    }

    // Рендеринг строки данных торрента
    const rowClone = rowTemplate.content.cloneNode(true);
    const trElement = rowClone.querySelector('.data-row');

    // Логика распределения цветов:
    // dataRowIndex = 0 (четный шаг по счету, % 2 === 0) -> row-odd (белый)
    // dataRowIndex = 1 (нечетный шаг по счету, % 2 === 1) -> row-even (серый)
    if (dataRowIndex % 2 === 1) {
      trElement.classList.add('row-even'); // Серый фон
    } else {
      trElement.classList.add('row-odd');  // Белый фон
    }
    dataRowIndex++; // Увеличиваем индекс только для раздач

    // Заполнение данных
    const aLink = rowClone.querySelector('[data-field="title"]');
    aLink.textContent = row.title;
    aLink.title = row.title;
    aLink.addEventListener('click', (e) => {
      e.preventDefault();
      showTorrentDetails(row);
    });

    rowClone.querySelector('[data-field="size"]').textContent = row.size;
    const forumCell = rowClone.querySelector('[data-field="forum"]');
    const forumLabel = row.subcategory ? `${row.subcategory} — ${row.forum}` : row.forum;
    forumCell.textContent = '';
    forumCell.title = forumLabel;

    if (row.subcategory) {
      const subLink = document.createElement('a');
      subLink.className = 'inline-filter-link';
      subLink.textContent = row.subcategory;
      subLink.title = `Показать подкатегорию «${row.subcategory}» (сначала новые)`;
      subLink.addEventListener('click', (e) => {
        e.preventDefault();
        browseBySubcategory(row.subcategory);
      });
      forumCell.appendChild(subLink);

      const sep = document.createElement('span');
      sep.className = 'inline-filter-sep';
      sep.textContent = '—';
      forumCell.appendChild(sep);
    }

    if (row.forum) {
      const fLink = document.createElement('a');
      fLink.className = 'inline-filter-link';
      fLink.textContent = row.forum;
      fLink.title = `Показать форум «${row.forum}» (сначала новые)`;
      fLink.addEventListener('click', (e) => {
        e.preventDefault();
        browseByForum(row.forum);
      });
      forumCell.appendChild(fLink);
    }

    const dateCell = rowClone.querySelector('[data-field="date"]');
    if (row.date) {
      dateCell.textContent = row.date.toString().slice(0, 16).replace(/-/g, '.');
    } else {
      dateCell.textContent = '';
    }

    fragment.appendChild(rowClone);
  });

  tableBody.appendChild(fragment);

}


// Показ детальной карточки раздачи
function showTorrentDetails(torrent) {
  const listViewContainer = document.getElementById('listViewContainer');
  const detailsViewContainer = document.getElementById('detailsViewContainer');

  // Скрываем список
  listViewContainer.style.display = 'none';
  detailsViewContainer.style.display = 'flex';

  // Готовим данные
  const cleanHash = torrent.hash.toLowerCase();
  const magnetQuery = "magnet:?xt=urn:btih:" + cleanHash;
  const webUrl = forumTopicLink + torrent.id;

  //  Получаем шаблон из HTML и клонируем его
  const template = document.getElementById('torrentDetailsTemplate');
  const clone = template.content.cloneNode(true);

  //  Безопасно заполняем текстовые поля (защита от инъекций кода в torrent.title)
  clone.querySelector('[data-field="title"]').textContent = torrent.title;
  clone.querySelector('[data-field="id"]').textContent = torrent.id;
  clone.querySelector('[data-field="hash"]').textContent = cleanHash;
  clone.querySelector('[data-field="size"]').textContent = torrent.size;
  //clone.querySelector('[data-field="date"]').textContent = torrent.date;
  // Заменяем строчку заполнения даты в функции showTorrentDetails:
  if (torrent.date) {
    // Приводим к объекту даты (заменяем точки на дефисы, чтобы JS гарантированно её распарсил)
    const dateObj = new Date(torrent.date.toString().replace(/\./g, '-'));

    if (!isNaN(dateObj)) {
      // Встроенный российский формат без секунд
      const ruFormatter = new Intl.DateTimeFormat('ru-RU', {
        day: '2-digit',
        month: '2-digit',
        year: 'numeric',
        hour: '2-digit',
        minute: '2-digit'
      });
      clone.querySelector('[data-field="date"]').textContent = ruFormatter.format(dateObj);
    } else {
      clone.querySelector('[data-field="date"]').textContent = torrent.date;
    }
  } else {
    clone.querySelector('[data-field="date"]').textContent = '';
  }


  const forumField = clone.querySelector('[data-field="forum"]');
  forumField.textContent = torrent.forum;
  if (torrent.forum) {
    forumField.classList.add('clickable-filter');
    forumField.title = 'Показать все раздачи этого форума (сначала новые)';
    forumField.addEventListener('click', () => browseByForum(torrent.forum));
  }

  const categoryField = clone.querySelector('[data-field="category"]');
  categoryField.textContent = torrent.category;
  if (torrent.category) {
    categoryField.classList.add('clickable-filter');
    categoryField.title = 'Показать все раздачи этой категории (сначала новые)';
    categoryField.addEventListener('click', () => browseByCategory(torrent.category));
  }

  const subcatRow = clone.querySelector('[data-row="subcategory"]');
  const subcatField = clone.querySelector('[data-field="subcategory"]');
  if (torrent.subcategory) {
    subcatField.textContent = torrent.subcategory;
    subcatField.classList.add('clickable-filter');
    subcatField.title = 'Показать все раздачи этой подкатегории (сначала новые)';
    subcatField.addEventListener('click', () => browseBySubcategory(torrent.subcategory));
    subcatRow.style.display = 'flex';
  } else {
    subcatRow.style.display = 'none';
  }

  const descContainer = clone.querySelector('[data-field="description"]');
  const btnToggleRaw = clone.querySelector('[data-action="toggle-raw"]');

  // Находим кнопки внутри клонированного фрагмента
  const btnBack = clone.querySelector('[data-action="back"]');
  const btnMagnet = clone.querySelector('[data-action="magnet"]');
  const btnCopy = clone.querySelector('[data-action="copy"]');
  const btnWeb = clone.querySelector('[data-action="web"]');

  // Навешиваем обработчики событий Tauri
  btnBack.addEventListener('click', function () {
    currentDetailSessionId++;
    detailsViewContainer.style.display = 'none';
    listViewContainer.style.display = 'flex';
  });

  btnMagnet.addEventListener('click', async function () {
    try {
      await invoke("plugin:opener|open_url", { url: magnetQuery });
    } catch (e) { console.error(e); }
  });

  btnCopy.addEventListener('click', async function () {
    try {
      await invoke("plugin:clipboard-manager|write_text", { text: magnetQuery });
    } catch (e) {
      navigator.clipboard.writeText(magnetQuery);
    }
    const oldText = btnCopy.textContent;
    btnCopy.textContent = '✅ Скопирован';
    setTimeout(() => { btnCopy.textContent = oldText; }, 1200);
  });

  btnWeb.addEventListener('click', async function () {
    try {
      await invoke("plugin:opener|open_url", { url: webUrl });
    } catch (err) { console.error(err); }
  });

  // Очищаем контейнер и вставляем готовый DOM-элемент
  detailsViewContainer.innerHTML = '';
  detailsViewContainer.appendChild(clone);

  // Показываем контейнер
  detailsViewContainer.style.display = 'flex';

  // Загружаем и распаковываем описание по требованию
  const sessionId = ++currentDetailSessionId;
  loadTorrentDescription(torrent.id, descContainer, btnToggleRaw, sessionId);
}

// Безопасный DOM-рендерер BBCode (без innerHTML) с асинхронной загрузкой изображений
function renderBBCodeToFragment(text, imageTasks) {
  const root = document.createDocumentFragment();
  const stack = [{ tag: null, node: root }];
  const tagRegex = /\[(\/?)(b|i|u|s|size|color|hr|br|spoiler|url|img|quote|code|align|font|pre|list|\*)(?:=([^\]]*))?\]/gi;

  let lastIndex = 0;
  let match;

  const currentNode = () => stack[stack.length - 1].node;
  const isInsideUrl = () => stack.some(entry => entry.tag === 'url');

  const appendText = (str) => {
    if (!str) return;
    currentNode().appendChild(document.createTextNode(str));
  };

  const openExternal = (url) => {
    if (!/^https?:\/\//i.test(url)) return;
    invoke("plugin:opener|open_url", { url }).catch(err => console.error(err));
  };

  while ((match = tagRegex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      appendText(text.slice(lastIndex, match.index));
    }
    lastIndex = tagRegex.lastIndex;

    const isClose = match[1] === '/';
    const tag = match[2].toLowerCase();
    const rawAttr = (match[3] || '').trim().replace(/^["']|["']$/g, '');

    if (!isClose) {
      if (tag === 'hr') {
        const hr = document.createElement('hr');
        hr.className = 'bb-hr';
        currentNode().appendChild(hr);
      } else if (tag === 'br') {
        currentNode().appendChild(document.createElement('br'));
      } else if (tag === '*') {
        appendText('\n• ');
      } else if (tag === 'img') {
        const closeIdx = text.toLowerCase().indexOf('[/img]', lastIndex);
        if (closeIdx !== -1) {
          const imgUrl = text.slice(lastIndex, closeIdx).trim();
          lastIndex = closeIdx + 6;
          tagRegex.lastIndex = lastIndex;
          if (/^https?:\/\//i.test(imgUrl)) {
            const wrapper = document.createElement('span');
            wrapper.className = 'bb-img-wrapper';
            const align = rawAttr.toLowerCase();
            if (align === 'right') wrapper.classList.add('bb-img-right');
            else if (align === 'left') wrapper.classList.add('bb-img-left');

            const placeholder = document.createElement('span');
            placeholder.className = 'bb-img-loading';
            placeholder.textContent = '🖼 Загрузка изображения...';
            wrapper.appendChild(placeholder);
            currentNode().appendChild(wrapper);

            imageTasks.push({
              url: imgUrl,
              wrapper,
              insideLink: isInsideUrl(),
              openExternal
            });
          }
        }
      } else if (tag === 'url') {
        if (rawAttr && /^https?:\/\//i.test(rawAttr)) {
          const a = document.createElement('a');
          a.className = 'bb-link';
          a.title = rawAttr;
          a.addEventListener('click', (e) => {
            e.preventDefault();
            openExternal(rawAttr);
          });
          currentNode().appendChild(a);
          stack.push({ tag: 'url', node: a });
        } else {
          const closeIdx = text.toLowerCase().indexOf('[/url]', lastIndex);
          if (closeIdx !== -1) {
            const inner = text.slice(lastIndex, closeIdx).trim();
            lastIndex = closeIdx + 6;
            tagRegex.lastIndex = lastIndex;
            if (/^https?:\/\//i.test(inner)) {
              const a = document.createElement('a');
              a.className = 'bb-link';
              a.textContent = inner;
              a.title = inner;
              a.addEventListener('click', (e) => {
                e.preventDefault();
                openExternal(inner);
              });
              currentNode().appendChild(a);
            } else {
              appendText(inner);
            }
          }
        }
      } else if (tag === 'spoiler') {
        const details = document.createElement('details');
        details.className = 'bb-spoiler';
        const summary = document.createElement('summary');
        summary.textContent = rawAttr || 'Спойлер';
        const body = document.createElement('div');
        body.className = 'bb-spoiler-body';
        details.appendChild(summary);
        details.appendChild(body);
        currentNode().appendChild(details);
        stack.push({ tag, node: body });
      } else if (tag === 'b' || tag === 'i' || tag === 'u' || tag === 's') {
        const elName = tag === 'b' ? 'strong' : tag === 'i' ? 'em' : tag;
        const el = document.createElement(elName);
        currentNode().appendChild(el);
        stack.push({ tag, node: el });
      } else if (tag === 'size') {
        const span = document.createElement('span');
        const px = parseInt(rawAttr, 10);
        if (!isNaN(px) && px >= 10 && px <= 32) {
          span.style.fontSize = px + 'px';
        }
        currentNode().appendChild(span);
        stack.push({ tag, node: span });
      } else if (tag === 'color') {
        const span = document.createElement('span');
        if (/^[a-zA-Z]+$|^#[0-9a-fA-F]{3,6}$/.test(rawAttr)) {
          span.style.color = rawAttr;
        }
        currentNode().appendChild(span);
        stack.push({ tag, node: span });
      } else if (tag === 'quote') {
        const div = document.createElement('div');
        div.className = 'bb-quote';
        if (rawAttr) {
          const author = document.createElement('strong');
          author.textContent = rawAttr + ': ';
          div.appendChild(author);
        }
        currentNode().appendChild(div);
        stack.push({ tag, node: div });
      } else if (tag === 'code' || tag === 'pre') {
        const code = document.createElement('code');
        code.className = 'bb-code';
        currentNode().appendChild(code);
        stack.push({ tag, node: code });
      } else if (tag === 'align' || tag === 'font' || tag === 'list') {
        const span = document.createElement('span');
        currentNode().appendChild(span);
        stack.push({ tag, node: span });
      }
    } else {
      for (let i = stack.length - 1; i >= 1; i--) {
        if (stack[i].tag === tag) {
          stack.length = i;
          break;
        }
      }
    }
  }

  if (lastIndex < text.length) {
    appendText(text.slice(lastIndex));
  }

  return root;
}

function runImageLoadQueue(tasks, sessionId) {
  const MAX_CONCURRENCY = 4;
  let nextIdx = 0;

  async function worker() {
    while (nextIdx < tasks.length) {
      if (sessionId !== currentDetailSessionId) return;
      const task = tasks[nextIdx++];
      try {
        const dataUri = await invoke("fetch_image", { url: task.url });
        if (sessionId !== currentDetailSessionId) return;
        const img = document.createElement('img');
        img.className = 'bb-img';
        img.src = dataUri;
        img.alt = '';
        img.title = task.insideLink ? task.url : 'Кликните для увеличения/уменьшения';
        if (!task.insideLink) {
          img.addEventListener('click', () => {
            img.classList.toggle('bb-img-expanded');
          });
        }
        task.wrapper.innerHTML = '';
        task.wrapper.appendChild(img);
      } catch (_err) {
        if (sessionId !== currentDetailSessionId) return;
        task.wrapper.innerHTML = '';
        const fallback = document.createElement('a');
        fallback.className = 'bb-img-link';
        fallback.textContent = '🖼 ' + task.url + ' (недоступно)';
        fallback.title = 'Не удалось загрузить изображение; нажмите, чтобы открыть в браузере';
        fallback.addEventListener('click', (e) => {
          e.preventDefault();
          e.stopPropagation();
          task.openExternal(task.url);
        });
        task.wrapper.appendChild(fallback);
      }
    }
  }

  const workerCount = Math.min(MAX_CONCURRENCY, tasks.length);
  for (let i = 0; i < workerCount; i++) {
    worker();
  }
}

async function loadTorrentDescription(fileId, container, toggleBtn, sessionId) {
  let showingRaw = false;
  try {
    const rawText = await invoke("get_torrent_description", { fileId });
    if (sessionId !== currentDetailSessionId) return;

    if (!rawText) {
      container.innerHTML = '';
      const emptySpan = document.createElement('span');
      emptySpan.className = 'description-status';
      emptySpan.textContent = 'Описание отсутствует в базе данных.';
      container.appendChild(emptySpan);
      return;
    }

    const renderCurrent = () => {
      container.innerHTML = '';
      if (showingRaw) {
        const pre = document.createElement('pre');
        pre.className = 'description-raw';
        pre.textContent = rawText;
        container.appendChild(pre);
        toggleBtn.textContent = 'Форматированный вид';
      } else {
        const imageTasks = [];
        container.appendChild(renderBBCodeToFragment(rawText, imageTasks));
        toggleBtn.textContent = 'Исходный BBCode';
        if (imageTasks.length > 0) {
          runImageLoadQueue(imageTasks, sessionId);
        }
      }
    };

    toggleBtn.style.display = 'inline-block';
    toggleBtn.addEventListener('click', () => {
      showingRaw = !showingRaw;
      renderCurrent();
    });

    renderCurrent();
  } catch (err) {
    if (sessionId !== currentDetailSessionId) return;
    container.innerHTML = '';
    const errSpan = document.createElement('span');
    errSpan.className = 'description-status';
    errSpan.textContent = 'Ошибка загрузки описания: ' + err;
    container.appendChild(errSpan);
  }
}

// Обновление пагинации с использованием шаблона
function updateTablePagination() {
  const currentPage = Math.floor(currentOffset / currentLimit) + 1;
  const maxPage = Math.ceil(totalRows / currentLimit) || 1;

  // Получаем и клонируем шаблон информации о страницах
  const template = document.getElementById('paginationInfoTemplate');
  const clone = template.content.cloneNode(true);

  // Безопасно заполняем только числовые показатели
  clone.querySelector('[data-field="current"]').textContent = currentPage;
  clone.querySelector('[data-field="max"]').textContent = maxPage;
  clone.querySelector('[data-field="total"]').textContent = totalRows;

  //  Очищаем контейнер и вставляем готовый DOM-фрагмент
  pageInfo.innerHTML = '';
  pageInfo.appendChild(clone);

  // Управляем активностью кнопок (стили подтянутся из CSS автоматически)
  prevBtn.disabled = (currentOffset === 0);
  nextBtn.disabled = (currentOffset + currentLimit >= totalRows);
}

function setActivePresetButton(activeButton) {
  [btnAll, btnRecent, btnLarge, btnSmall].forEach(btn => btn.classList.remove('active-preset'));
  activeButton.classList.add('active-preset');
}

async function executeSearch() {
  currentSearch = searchInput.value;
  currentOffset = 0;
  // Вместо ручной перезаписи текста кнопке вешается класс спиннера
  btnSearch.classList.add('btn-search-loading');
  try {
    await updateTable();
  } catch (err) {
    console.error(err);
  } finally {
    // Убираем спиннер, оригинальный текст кнопки ("Поиск") возвращается сам
    btnSearch.classList.remove('btn-search-loading');
  }
}

// --- НАВЕШИВАНИЕ СОБЫТИЙ ---
btnToggleSettings.addEventListener('click', (e) => {
  e.stopPropagation();
  settingsDropdown.classList.toggle('show');
});

document.addEventListener('click', (e) => {
  if (!settingsDropdown.contains(e.target) && e.target !== btnToggleSettings) {
    settingsDropdown.classList.remove('show');
  }
});

btnSelectAllCategories.addEventListener('click', async () => {
  selectedCategories = allCategories.map(c => c.code);
  browseCategoryName = '';
  isBrowsingSingle = false;
  currentSubcategory = '';
  currentForum = '';
  currentOffset = 0;
  subcategorySelect.value = '';
  forumSelect.value = '';
  renderCategoryCheckboxes();
  await persistSelectedCategories();
  await updateSubcategoriesList();
  await updateForumsList();
  await updateTable();
});

btnClearCategories.addEventListener('click', async () => {
  selectedCategories = [];
  browseCategoryName = '';
  isBrowsingSingle = false;
  currentSubcategory = '';
  currentForum = '';
  currentOffset = 0;
  subcategorySelect.value = '';
  forumSelect.value = '';
  renderCategoryCheckboxes();
  await persistSelectedCategories();
  await updateSubcategoriesList();
  await updateForumsList();
  await updateTable();
});

subcategorySelect.addEventListener('change', async (e) => {
  currentSubcategory = e.target.value;
  currentForum = '';
  currentOffset = 0;
  forumSelect.value = '';
  if (currentSubcategory) resetSortToDateDesc();
  await updateForumsList();
  await updateTable();
});

forumSelect.addEventListener('change', async (e) => {
  currentForum = e.target.value;
  currentOffset = 0;
  if (currentForum) resetSortToDateDesc();
  await updateTable();
});

btnSearch.addEventListener('click', executeSearch);
searchInput.addEventListener('keydown', async (e) => { if (e.key === 'Enter') { await executeSearch(); } });
btnBrowseDb.addEventListener('click', browseDatabaseFile);
limitSelect.addEventListener('change', (e) => { currentLimit = parseInt(e.target.value, 10); currentOffset = 0; updateTable(); });
prevBtn.addEventListener('click', () => { currentOffset = Math.max(0, currentOffset - currentLimit); updateTable(); });
nextBtn.addEventListener('click', () => { if (currentOffset + currentLimit < totalRows) { currentOffset += currentLimit; updateTable(); } });
btnAll.addEventListener('click', () => { currentPreset = 'all'; currentOffset = 0; setActivePresetButton(btnAll); updateTable(); });
btnRecent.addEventListener('click', () => { currentPreset = 'recent'; currentOffset = 0; setActivePresetButton(btnRecent); updateTable(); });
btnLarge.addEventListener('click', () => { currentPreset = 'large'; currentOffset = 0; setActivePresetButton(btnLarge); updateTable(); });
btnSmall.addEventListener('click', () => { currentPreset = 'small'; currentOffset = 0; setActivePresetButton(btnSmall); updateTable(); });


startApplication();

