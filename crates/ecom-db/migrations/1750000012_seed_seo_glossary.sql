-- Seed data for SEO glossary.
-- 30+ research peptide terms targeting long-tail keywords.
-- Each term has a slug, definition, category, and related products.

INSERT INTO seo_glossary (term, slug, definition, category, related_products, related_terms) VALUES

-- ── Peptides ───────────────────────────────────────────────────
('BPC-157', 'bpc-157',
 'A synthetic pentadecapeptide (15 amino acids) derived from human gastric juice body protection compound. Studied extensively for tissue repair, gastrointestinal protection, and wound healing in preclinical models.',
 'peptide', ARRAY['bpc-157'], ARRAY['tb-500', 'ghk-cu']),

('TB-500', 'tb-500',
 'A synthetic fragment of Thymosin Beta-4, specifically the active 43-amino-acid region responsible for cell migration and differentiation. Promotes actin polymerisation and angiogenesis in tissue repair research.',
 'peptide', ARRAY['tb-500'], ARRAY['bpc-157', 'ghk-cu']),

('GHK-Cu', 'ghk-cu',
 'Glycyl-L-histidyl-L-lysine copper — a naturally occurring tripeptide-copper complex found in human plasma. Studied for wound healing, collagen synthesis, tissue remodelling, and skin regeneration.',
 'peptide', ARRAY['ghk-cu'], ARRAY['bpc-157']),

('Semax', 'semax',
 'A synthetic analogue of adrenocorticotropic hormone (ACTH) fragment ACTH(4-10). A neuropeptide studied for neuroprotective, nootropic, and immunomodulatory properties through melanocortin receptor pathways.',
 'peptide', ARRAY['semax'], ARRAY['selank']),

('Selank', 'selank',
 'A synthetic analogue of the immunomodulatory peptide Tuftsin. A neuropeptide studied for anxiolytic, nootropic, and immunomodulatory properties through the GABAergic system.',
 'peptide', ARRAY['selank'], ARRAY['semax']),

('Melanotan II', 'melanotan-ii',
 'A synthetic cyclic heptapeptide analogue of alpha-melanocyte stimulating hormone (alpha-MSH). A non-selective melanocortin receptor agonist activating MC1R, MC3R, MC4R, and MC5R.',
 'peptide', ARRAY['melanotan-ii'], ARRAY['semax']),

-- ── Techniques ─────────────────────────────────────────────────
('HPLC Purity', 'hplc-purity',
 'High-Performance Liquid Chromatography — an analytical technique used to determine the purity of synthesised peptides. Measures the percentage of the target compound relative to impurities. Industry standard is >= 98% for research peptides.',
 'technique', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii', 'semax', 'selank', 'bacteriostatic-water'], ARRAY['mass-spectrometry', 'coa']),

('Mass Spectrometry', 'mass-spectrometry',
 'An analytical technique that measures the mass-to-charge ratio of ions. Used alongside HPLC to confirm the molecular identity of synthesised peptides, ensuring the compound matches the expected molecular weight.',
 'technique', ARRAY['bpc-157', 'tb-500', 'ghk-cu'], ARRAY['hplc-purity']),

('Lyophilisation', 'lyophilisation',
 'Freeze-drying — a process that removes water from a frozen sample under vacuum. Used to stabilise peptides for long-term storage by converting them into a dry powder form that can be reconstituted before use.',
 'technique', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii', 'semax', 'selank'], ARRAY['reconstitution']),

('Reconstitution', 'reconstitution',
 'The process of adding a solvent (typically bacteriostatic water) to a lyophilised peptide powder to create a working solution. The concentration and solvent choice depend on the peptide and experimental requirements.',
 'technique', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii', 'semax', 'selank'], ARRAY['lyophilisation', 'bacteriostatic-water']),

('Solid-Phase Peptide Synthesis (SPPS)', 'spps',
 'The standard method for chemical synthesis of peptides. Amino acids are sequentially added to a growing peptide chain attached to an insoluble resin support. Uses coupling reagents like HBTU, HATU, or PyBOP.',
 'technique', ARRAY['bpc-157', 'tb-500', 'ghk-cu'], ARRAY['coupling-reagents', 'tfa-salts']),

('Coupling Reagents', 'coupling-reagents',
 'Chemical agents used in SPPS to activate the carboxyl group of amino acids for peptide bond formation. Common examples include HBTU, HATU, PyBOP, and DIC/HOBt mixtures.',
 'technique', ARRAY[]::text[], ARRAY['spps']),

('TFA Salts', 'tfa-salts',
 'Trifluoroacetic acid salts that remain after peptide cleavage from the SPPS resin. TFA is used as a cleavage agent but residual salts can affect peptide solubility and biological activity. Removal or reduction is often necessary.',
 'technique', ARRAY[]::text[], ARRAY['spps', 'coupling-reagents']),

('Bacteriostatic Water', 'bacteriostatic-water',
 'Sterile water containing 0.9% benzyl alcohol as a preservative. The standard solvent for reconstituting lyophilised research peptides. The preservative inhibits bacterial growth, making it suitable for multiple withdrawals.',
 'equipment', ARRAY['bacteriostatic-water'], ARRAY['reconstitution']),

-- ── General Terms ──────────────────────────────────────────────
('Certificate of Analysis (COA)', 'coa',
 'A document provided with each batch of research peptides detailing the results of quality control testing. Includes HPLC purity data, mass spectrometry identity confirmation, visual appearance assessment, and storage recommendations.',
 'general', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii', 'semax', 'selank'], ARRAY['hplc-purity', 'mass-spectrometry']),

('Batch Number', 'batch-number',
 'A unique identifier assigned to a specific production run of a research peptide. Used to trace the manufacturing history, quality control results, and expiry date for each batch.',
 'general', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii', 'semax', 'selank'], ARRAY['coa']),

('In Vitro Research', 'in-vitro-research',
 'Studies performed outside a living organism, typically in test tubes or culture dishes. All research peptides sold by Kingston Peptides are intended for in vitro research and analytical purposes only.',
 'general', ARRAY[]::text[], ARRAY[]::text[]),

('Peptide Fragment', 'peptide-fragment',
 'A shorter chain of amino acids derived from a larger parent peptide. Fragments often retain the biological activity of specific regions of the parent molecule. TB-500 is a fragment of Thymosin Beta-4.',
 'general', ARRAY['tb-500', 'bpc-157'], ARRAY[]::text[]),

('CAS Number', 'cas-number',
 'A unique numerical identifier assigned by the Chemical Abstracts Service to every chemical substance described in scientific literature. Used to unambiguously identify compounds in regulatory and research contexts.',
 'general', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii'], ARRAY[]::text[]),

('Purity Grade', 'purity-grade',
 'The measured purity level of a research chemical, typically expressed as a percentage. Research peptides are commonly available in 95%, 98%, and 99%+ grades. Higher purity reduces the risk of confounding experimental results.',
 'general', ARRAY['bpc-157', 'tb-500', 'ghk-cu', 'melanotan-ii', 'semax', 'selank'], ARRAY['hplc-purity']),

('Melanocortin Receptor', 'melanocortin-receptor',
 'A family of G protein-coupled receptors (MC1R-MC5R) activated by melanocortin peptides. Involved in pigmentation, appetite regulation, sexual function, and energy homeostasis. Melanotan II is a non-selective agonist.',
 'general', ARRAY['melanotan-ii', 'semax'], ARRAY[]::text[]),

('Actin Polymerisation', 'actin-polymerisation',
 'The process by which actin monomers assemble into filamentous actin (F-actin). Critical for cell migration, wound healing, and cytoskeletal rearrangement. TB-500 promotes actin polymerisation as its primary mechanism.',
 'general', ARRAY['tb-500'], ARRAY[]::text[]),

('GABAergic System', 'gabaergic-system',
 'The neurotransmitter system involving gamma-aminobutyric acid (GABA), the primary inhibitory neurotransmitter in the central nervous system. Selank modulates this system for anxiolytic effects.',
 'general', ARRAY['selank'], ARRAY[]::text[]),

('Intranasal Administration', 'intranasal-administration',
 'Delivery of a substance through the nasal passages, providing direct access to the central nervous system via the olfactory and trigeminal nerve pathways. Common route for neuropeptide research.',
 'general', ARRAY['semax', 'selank'], ARRAY[]::text[]);
