# PgWatch Website Plan

A comprehensive plan for building a modern, professional product landing page for **PgWatch**.

## 1. Goal & Positioning
- **Objective:** Showcase PgWatch as the premier native PostgreSQL workspace for Linux / GNOME, driving downloads, GitHub stars, and community adoption.
- **Tone:** Clean, professional, developer-focused, and aligned with GNOME design principles (minimalist, distraction-free, polished).
- **Hosting Target:** GitHub Pages or Netlify/Vercel.

---

## 2. Page Structure & Sections

### **Header / Navigation Bar**
- **Logo & Title:** PgWatch icon + name.
- **Nav Links:** *Features*, *Screenshots*, *Architecture*, *Documentation*.
- **CTA Actions:** **GitHub** icon link and a primary **Download** button.

### **Hero Section**
- **Headline:** *"A native PostgreSQL workspace for GNOME."*
- **Subheadline:** Explore databases, write SQL, inspect query plans, monitor sessions and locks, and understand PostgreSQL performance with native speed.
- **Primary CTAs:** 
  - `[ Get PgWatch ]` (links to Flatpak / GitHub releases)
  - `[ View on GitHub ⭐ ]`
- **Hero Visual:** A large, high-res framed screenshot of PgWatch in action (`assets/images/01.png`).

### **Key Features Grid**
- **SQL Editor & Execution:** Multi-statement queries, selection run (`Ctrl+Enter`), syntax highlighting, and duration feedback.
- **Database Explorer:** Schema browsing, table inspection, row counts, and 100-row quick previews.
- **Query Results Grid:** Virtualized column view, `NULL` vs empty distinction, CSV/TSV export.
- **Sessions & Locks Monitoring:** Real-time `pg_stat_activity`, wait events, and blocking session tree relationships.
- **Query History & Redaction:** Session query history search, replay, and automatic sensitive password redaction (`PASSWORD $$x$$`).
- **EXPLAIN Plan Analysis:** Visualized query execution plans, node inspection, and estimated vs. actual row counts.
- **Performance Insights:** Cache hit ratios, index usage, and database activity statistics.
- **Secure Keyring Integration:** Native Secret Service credential storage and TLS modes (`Prefer`, `Require`, `Disable`).

### **Visual Gallery / UI Showcase**
- Tabbed or card-based screenshot showcase featuring:
  - SQL Editor & Results workspace (`01.png`)
  - Query grid, sorting, and export tools (`02.png`)
  - Database schema and table inspector (`03.png`)

### **Tech Stack & Architecture Highlights**
- **Rust** + **GTK4** + **Libadwaita** (Native GNOME look & feel)
- **tokio-postgres** & **sqlparser** (Robust async database handling)
- **Meson + Cargo** (Standard Linux packaging)

### **Footer**
- Copyright notice and developer credit.
- License badge (GPL-3.0-or-later).
- Quick links to GitHub, Issue Tracker, and Documentation.

---

## 3. Tech Stack Recommendation for the Website
- **Static HTML/CSS + Tailwind CSS:** Zero build steps, highly performant, easy to host directly on GitHub Pages.
- **Alternative:** Astro or Hugo for multi-page documentation support.

---

## 4. Hosting & Deployment Strategy
- **Hosting:** GitHub Pages via the `docs/` folder or a dedicated release branch.
