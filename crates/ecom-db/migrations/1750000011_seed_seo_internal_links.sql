-- Seed data for SEO internal links.
-- Maps blog posts to their related products and cross-links between blog posts.
-- This is the foundation for "Related Products" on blog pages and "Related Reading" on product pages.

-- ── BPC-157 blog posts → bpc-157 product ──────────────────────
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'bpc-157-dosage-protocol', 'product', 'bpc-157', 'Buy BPC-157 Research Peptide — 98%+ HPLC Purity', 'related'),
('blog', 'bpc-157-mechanism-action', 'product', 'bpc-157', 'Buy BPC-157 Research Peptide — 98%+ HPLC Purity', 'related'),
('blog', 'bpc-157-vs-tb-500-comparison', 'product', 'bpc-157', 'Buy BPC-157 Research Peptide — 98%+ HPLC Purity', 'related'),
('blog', 'best-peptide-tissue-repair', 'product', 'bpc-157', 'Buy BPC-157 Research Peptide — 98%+ HPLC Purity', 'related');

-- ── TB-500 blog posts → tb-500 product ────────────────────────
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'tb-500-actin-binding-mechanism', 'product', 'tb-500', 'Buy TB-500 Research Peptide — 98%+ HPLC Purity', 'related'),
('blog', 'bpc-157-vs-tb-500-comparison', 'product', 'tb-500', 'Buy TB-500 Research Peptide — 98%+ HPLC Purity', 'related'),
('blog', 'best-peptide-tissue-repair', 'product', 'tb-500', 'Buy TB-500 Research Peptide — 98%+ HPLC Purity', 'related');

-- ── GHK-Cu blog posts → ghk-cu product ────────────────────────
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'ghk-cu-skin-research', 'product', 'ghk-cu', 'Buy GHK-Cu Research Peptide — 98%+ HPLC Purity', 'related'),
('blog', 'best-peptide-tissue-repair', 'product', 'ghk-cu', 'Buy GHK-Cu Research Peptide — 98%+ HPLC Purity', 'related');

-- ── Melanotan blog posts → melanotan-ii product ────────────────
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'melanotan-1-vs-melanotan-2', 'product', 'melanotan-ii', 'Buy Melanotan II Research Peptide — 98%+ HPLC Purity', 'related');

-- ── Bacteriostatic water blog posts → bacteriostatic-water product ──
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'bacteriostatic-water-guide-expanded', 'product', 'bacteriostatic-water', 'Buy Bacteriostatic Water —Sterile Reconstitution Solvent', 'related'),
('blog', 'peptide-reconstitution-best-practices', 'product', 'bacteriostatic-water', 'Buy Bacteriostatic Water —Sterile Reconstitution Solvent', 'related');

-- ── General peptide blog posts → relevant products ─────────────
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'peptide-reconstitution-best-practices', 'product', 'bpc-157', 'Reconstitution guide for BPC-157', 'inline'),
('blog', 'peptide-reconstitution-best-practices', 'product', 'tb-500', 'Reconstitution guide for TB-500', 'inline'),
('blog', 'peptide-degradation-signs', 'product', 'bpc-157', 'How to store BPC-157 properly', 'inline'),
('blog', 'peptide-degradation-signs', 'product', 'tb-500', 'How to store TB-500 properly', 'inline'),
('blog', 'peptide-batch-testing-guide', 'product', 'bpc-157', 'Verify BPC-157 batch quality', 'inline'),
('blog', 'where-to-buy-peptides-uk', 'product', 'bpc-157', 'Buy BPC-157 from Kingston Peptides', 'inline'),
('blog', 'where-to-buy-peptides-uk', 'product', 'tb-500', 'Buy TB-500 from Kingston Peptides', 'inline'),
('blog', 'peptide-vs-sarms-comparison', 'product', 'bpc-157', 'Compare BPC-157 with SARMs', 'inline');

-- ── Cross-links between blog posts (Related Reading) ───────────
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'bpc-157-dosage-protocol', 'blog', 'bpc-157-mechanism-action', 'BPC-157 Mechanism of Action — How It Works', 'related'),
('blog', 'bpc-157-dosage-protocol', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500 — Which Peptide for Your Research?', 'related'),
('blog', 'bpc-157-mechanism-action', 'blog', 'bpc-157-dosage-protocol', 'BPC-157 Dosage Protocol — Research Administration Guide', 'related'),
('blog', 'bpc-157-mechanism-action', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500 — Which Peptide for Your Research?', 'related'),
('blog', 'tb-500-actin-binding-mechanism', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500 — Which Peptide for Your Research?', 'related'),
('blog', 'tb-500-actin-binding-mechanism', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair — Comparison Guide', 'related'),
('blog', 'bpc-157-vs-tb-500-comparison', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair — Comparison Guide', 'related'),
('blog', 'bpc-157-vs-tb-500-comparison', 'blog', 'bpc-157-dosage-protocol', 'BPC-157 Dosage Protocol — Research Administration Guide', 'related'),
('blog', 'ghk-cu-skin-research', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair — Comparison Guide', 'related'),
('blog', 'best-peptide-tissue-repair', 'blog', 'bpc-157-dosage-protocol', 'BPC-157 Dosage Protocol — Research Administration Guide', 'related'),
('blog', 'best-peptide-tissue-repair', 'blog', 'tb-500-actin-binding-mechanism', 'TB-500 and Actin — The Structural Basis of Tissue Repair', 'related'),
('blog', 'best-peptide-tissue-repair', 'blog', 'ghk-cu-skin-research', 'GHK-Cu in Skin Research — Collagen, Elastin, Anti-Ageing', 'related'),
('blog', 'bacteriostatic-water-guide-expanded', 'blog', 'peptide-reconstitution-best-practices', 'Peptide Reconstitution Best Practices — Solvents and Stability', 'related'),
('blog', 'bacteriostatic-water-guide-expanded', 'blog', 'lyophilisation-process-peptides', 'Lyophilisation — How Research Peptides Are Freeze-Dried', 'related'),
('blog', 'peptide-reconstitution-best-practices', 'blog', 'bacteriostatic-water-guide-expanded', 'Bacteriostatic Water — Complete Preparation Guide', 'related'),
('blog', 'peptide-reconstitution-best-practices', 'blog', 'peptide-degradation-signs', 'Peptide Degradation — How to Tell If Your Sample Has Gone Bad', 'related'),
('blog', 'melanotan-1-vs-melanotan-2', 'blog', 'peptide-vs-sarms-comparison', 'Peptides vs SARMs — Mechanism, Safety, and Applications', 'related'),
('blog', 'peptide-vs-sarms-comparison', 'blog', 'peptide-reconstitution-best-practices', 'Peptide Reconstitution Best Practices', 'related'),
('blog', 'peptide-coupling-reagents-guide', 'blog', 'peptide-synthesis-spps-guide', 'Peptide Synthesis — A Guide to Solid-Phase Peptide Synthesis', 'related'),
('blog', 'peptide-synthesis-spps-guide', 'blog', 'tfa-salts-peptide-synthesis', 'TFA Salts in Peptide Synthesis — Risks and Removal', 'related'),
('blog', 'tfa-salts-peptide-synthesis', 'blog', 'peptide-coupling-reagents-guide', 'Peptide Coupling Reagents — HBTU, HATU, and PyBOP', 'related'),
('blog', 'lyophilisation-process-peptides', 'blog', 'peptide-reconstitution-best-practices', 'Peptide Reconstitution Best Practices', 'related'),
('blog', 'growth-hormone-secretagogue-comparison', 'blog', 'comparing-ghrp-growth-hormone-secretagogues', 'Comparing GHRPs — Ipamorelin vs GHRP-2 vs GHRP-6 vs Hexarelin', 'related'),
('blog', 'comparing-ghrp-growth-hormone-secretagogues', 'blog', 'growth-hormone-secretagogue-comparison', 'Growth Hormone Secretagogues — GHRP vs GHRH Pathways', 'related'),
('blog', 'peptide-batch-testing-guide', 'blog', 'where-to-buy-peptides-uk', 'Where to Buy Research Peptides in the UK', 'related'),
('blog', 'where-to-buy-peptides-uk', 'blog', 'peptide-batch-testing-guide', 'Peptide Batch Testing — What to Check Before Starting Research', 'related'),
('blog', 'research-peptide-regulations-by-country', 'blog', 'where-to-buy-peptides-uk', 'Where to Buy Research Peptides in the UK', 'related');

-- ── Product-to-blog links (Related Reading on product pages) ───
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('product', 'bpc-157', 'blog', 'bpc-157-dosage-protocol', 'BPC-157 Dosage Protocol: A Research Administration Guide', 'related'),
('product', 'bpc-157', 'blog', 'bpc-157-mechanism-action', 'BPC-157 Mechanism of Action: How the Gastric Pentadecapeptide Works', 'related'),
('product', 'bpc-157', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('product', 'tb-500', 'blog', 'tb-500-actin-binding-mechanism', 'TB-500 and Actin: The Structural Basis of Tissue Repair', 'related'),
('product', 'tb-500', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('product', 'tb-500', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair: BPC-157 vs TB-500 vs GHK-Cu', 'related'),
('product', 'ghk-cu', 'blog', 'ghk-cu-skin-research', 'GHK-Cu in Skin Research: Collagen, Elastin, and Anti-Ageing Evidence', 'related'),
('product', 'ghk-cu', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair: BPC-157 vs TB-500 vs GHK-Cu', 'related'),
('product', 'bacteriostatic-water', 'blog', 'bacteriostatic-water-guide-expanded', 'Bacteriostatic Water: Complete Preparation, Storage, and Safety Guide', 'related'),
('product', 'bacteriostatic-water', 'blog', 'peptide-reconstitution-best-practices', 'Peptide Reconstitution Best Practices: Solvents, Concentrations, and Stability', 'related'),
('product', 'melanotan-ii', 'blog', 'melanotan-1-vs-melanotan-2', 'Melanotan I vs Melanotan II: Structural and Pharmacological Differences', 'related'),
('product', 'semax', 'blog', 'growth-hormone-secretagogue-comparison', 'Growth Hormone Secretagogues: GHRP vs GHRH Pathways Explained', 'related'),
('product', 'selank', 'blog', 'peptide-vs-sarms-comparison', 'Peptides vs SARMs: Mechanism, Safety, and Research Applications', 'related');
