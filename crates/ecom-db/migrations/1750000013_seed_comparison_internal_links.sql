-- Add internal links from blog posts to comparison pages.
-- These links appear in the "Related Reading" section of blog posts.

-- BPC-157 blog posts -> BPC-157 vs TB-500 comparison
INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES
('blog', 'bpc-157-dosage-protocol', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('blog', 'bpc-157-mechanism-action', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('blog', 'bpc-157-vs-tb-500-comparison', 'blog', 'bpc-157-dosage-protocol', 'BPC-157 Dosage Protocol: A Research Administration Guide', 'related'),
('blog', 'best-peptide-tissue-repair', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),

-- TB-500 blog posts -> comparisons
('blog', 'tb-500-actin-binding-mechanism', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('blog', 'tb-500-actin-binding-mechanism', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair: Comparison Guide', 'related'),

-- Melanotan blog posts -> comparisons
('blog', 'melanotan-1-vs-melanotan-2', 'blog', 'peptide-vs-sarms-comparison', 'Peptides vs SARMs: Mechanism, Safety, and Applications', 'related'),

-- GHK-Cu blog posts -> comparisons
('blog', 'ghk-cu-skin-research', 'blog', 'best-peptide-tissue-repair', 'Best Peptides for Tissue Repair: Comparison Guide', 'related'),

-- General blog posts -> comparisons
('blog', 'peptide-vs-sarms-comparison', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('blog', 'where-to-buy-peptides-uk', 'blog', 'bpc-157-vs-tb-500-comparison', 'BPC-157 vs TB-500: Which Peptide for Your Research?', 'related'),
('blog', 'peptide-reconstitution-best-practices', 'blog', 'bacteriostatic-water-guide-expanded', 'Bacteriostatic Water: Complete Preparation Guide', 'related'),
('blog', 'peptide-batch-testing-guide', 'blog', 'where-to-buy-peptides-uk', 'Where to Buy Research Peptides in the UK', 'related'),
('blog', 'research-peptide-regulations-by-country', 'blog', 'where-to-buy-peptides-uk', 'Where to Buy Research Peptides in the UK', 'related')
ON CONFLICT DO NOTHING;