-- Remove the hardcoded admin password re-seed.
--
-- The original 1700000041 migration reset admin@kingstonpeptides.com to
-- "Admin123!" on EVERY migration run — a standing credential reset that
-- defeated any password change. Bootstrap now happens once at startup via
-- ADMIN_BOOTSTRAP_PASSWORD (see binary main.rs); this no-op replaces the
-- destructive body so checksum stability is preserved for environments
-- that already applied the original.
SELECT 1;
