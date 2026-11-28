// NetBork Interactive Documentation Scripts

document.addEventListener('DOMContentLoaded', () => {
  // 1. Copy buttons for all code blocks
  document.querySelectorAll('.copy-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      const codeEl = btn.closest('.code-block')?.querySelector('pre code');
      if (!codeEl) return;
      navigator.clipboard.writeText(codeEl.textContent || '').then(() => {
        const prev = btn.textContent;
        btn.textContent = 'Copied!';
        btn.style.borderColor = '#34d399';
        btn.style.color = '#6ee7b7';
        setTimeout(() => {
          btn.textContent = prev;
          btn.style.borderColor = '';
          btn.style.color = '';
        }, 1600);
      });
    });
  });

  // 2. Tabbed OS / protocol panels
  document.querySelectorAll('.tabs').forEach((group) => {
    const buttons = group.querySelectorAll('.tab-btn');
    const panels = group.querySelectorAll('.tab-panel');
    buttons.forEach((btn) => {
      btn.addEventListener('click', () => {
        const target = btn.getAttribute('data-tab');
        buttons.forEach((b) => b.classList.toggle('active', b === btn));
        panels.forEach((p) => p.classList.toggle('active', p.getAttribute('data-panel') === target));
      });
    });
  });

  // 3. Diagram Lightbox Zoom
  const lightbox = document.getElementById('lightbox');
  const lightboxImg = document.getElementById('lightbox-img');
  if (lightbox && lightboxImg) {
    document.querySelectorAll('.diagram-frame img').forEach((img) => {
      img.addEventListener('click', () => {
        lightboxImg.src = img.getAttribute('src') || '';
        lightboxImg.alt = img.getAttribute('alt') || '';
        lightbox.classList.add('open');
      });
    });
    lightbox.addEventListener('click', () => lightbox.classList.remove('open'));
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') lightbox.classList.remove('open');
    });
  }

  // 4. Mobile Sidebar Drawer
  const toggleBtn = document.getElementById('menu-toggle');
  const sidebar = document.getElementById('sidebar');
  if (toggleBtn && sidebar) {
    toggleBtn.addEventListener('click', () => sidebar.classList.toggle('open'));
    sidebar.querySelectorAll('.toc-link').forEach((a) => {
      a.addEventListener('click', () => sidebar.classList.remove('open'));
    });
  }

  // 5. Active TOC Spy
  const sections = Array.from(document.querySelectorAll('main section[id]'));
  const tocLinks = Array.from(document.querySelectorAll('.toc-link'));
  const observer = new IntersectionObserver(
    (entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          const id = entry.target.getAttribute('id');
          tocLinks.forEach((link) => {
            link.classList.toggle('active', link.getAttribute('href') === `#${id}`);
          });
        }
      });
    },
    { rootMargin: '-15% 0px -70% 0px' }
  );
  sections.forEach((sec) => observer.observe(sec));

  // 6. Live Documentation Filter / Jump Search (Ctrl+K or /)
  const searchInput = document.getElementById('doc-search');
  if (searchInput) {
    document.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        searchInput.focus();
      }
    });
    searchInput.addEventListener('input', () => {
      const q = searchInput.value.trim().toLowerCase();
      tocLinks.forEach((link) => {
        const targetId = (link.getAttribute('href') || '').replace('#', '');
        const sec = document.getElementById(targetId);
        const text = ((link.textContent || '') + ' ' + (sec?.textContent || '')).toLowerCase();
        const match = !q || text.includes(q);
        link.style.display = match ? 'block' : 'none';
      });
    });
    searchInput.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        const firstVisible = tocLinks.find((l) => l.style.display !== 'none');
        if (firstVisible) {
          firstVisible.click();
          searchInput.blur();
        }
      }
    });
  }
});
