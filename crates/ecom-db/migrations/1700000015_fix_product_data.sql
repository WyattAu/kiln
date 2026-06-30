-- Fix product data to match original peptide-web database
-- The seed migration used DO NOTHING so existing wrong data persisted

-- Remove Retatrutide (not in original product catalog)
DELETE FROM public.product_variants WHERE product_id = 'a0000000-0000-0000-0000-000000000011'::uuid;
DELETE FROM public.products WHERE slug = 'retatrutide';

-- Fix BPC-157
UPDATE public.products SET
    name = 'BPC-157',
    description = 'BPC-157 (Body Protection Compound) is a synthetic peptide comprising 15 amino acids derived from a human gastric juice protein. It demonstrates regenerative properties across multiple tissue types.',
    long_description = 'BPC-157 is a pentadecapeptide with the amino acid sequence GEPPPGKPADDAGLV. Originally isolated from human gastric juice, this compound has demonstrated significant regenerative capacity in preclinical studies involving tendon, muscle, ligament, and nerve tissue. BPC-157 appears to accelerate wound healing through upregulation of growth factor expression, including VEGF and eNOS. The peptide exhibits a dose-dependent effect on angiogenesis and has shown protective effects against gastrointestinal damage in animal models. Research indicates potential applications in musculoskeletal recovery, gut-brain axis modulation, and organ protection.',
    category = 'Gastric Pentadecapeptide',
    other_names = '["Body Protection Compound", "BPC 157", "BE-157"]'::jsonb,
    hidden_names = '["gepppgkpaddaglv", "bpc157"]'::jsonb,
    properties = '{"molecular_formula": "C62H98N16O22", "molecular_weight": "1419.53 g/mol", "amino_acid_sequence": "GEPPPGKPADDAGLV", "cas_number": "137525-51-0", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 1,
    is_active = true
WHERE slug = 'bpc-157';

-- Fix TB-500
UPDATE public.products SET
    name = 'TB-500',
    description = 'TB-500 (Thymosin Beta-4) is a fraction of the protein thymosin beta-4, consisting of 43 amino acids. It plays a key role in tissue regeneration, wound healing, and cell migration.',
    long_description = 'TB-500 is a synthetic fragment of the naturally occurring protein thymosin beta-4, consisting of 43 amino acids from the N-terminal region. This peptide is found in virtually all human cells and plays a critical role in wound healing, tissue regeneration, and inflammatory response modulation. TB-500 promotes cell migration, proliferation, and differentiation, particularly in dermal fibroblasts and endothelial cells. Research demonstrates its involvement in angiogenesis, blood vessel formation, and the regulation of actin polymerization. Preclinical studies have shown efficacy in cardiac repair following ischemic events, as well as in corneal and spinal cord injury models.',
    category = 'Endogenous G-Actin Sequestering Peptide',
    other_names = '["Thymosin Beta-4", "Tβ4", "TB4"]'::jsonb,
    hidden_names = '["thymosin beta 4", "tb500", "snkefdksslk"]'::jsonb,
    properties = '{"molecular_formula": "C212H350N56O78S", "molecular_weight": "4921 g/mol", "amino_acid_sequence": "SDKNLKKEKVKPEITVETIQEENGTEETVIKDKESVTKRKGCPI", "cas_number": "77591-33-4", "purity": ">=97%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, PBS"}'::jsonb,
    purity_label = '>=97%',
    popularity_rank = 2,
    is_active = true
WHERE slug = 'tb-500';

-- Fix GHK-Cu
UPDATE public.products SET
    name = 'GHK-Cu',
    description = 'GHK-Cu (Copper Peptide) is a naturally occurring tripeptide-copper complex with regenerative and remodelling properties for skin and tissue repair.',
    long_description = 'GHK-Cu is a tripeptide-copper complex that occurs naturally in human plasma, saliva, and urine. The complex consists of glycyl-L-histidyl-L-lysine chelated with copper(II) ions. GHK-Cu stimulates collagen synthesis, glycosaminoglycan production, and dermal fibroblast proliferation. It modulates extracellular matrix remodelling through regulation of metalloproteinase expression and inhibition of inflammatory cytokines. Research indicates roles in wound healing acceleration, scar remodelling, and skin rejuvenation through upregulation of decorin and downregulation of biglycan expression. The copper-coordinated form demonstrates enhanced stability and bioavailability compared to the free peptide.',
    category = 'Copper-Binding Tripeptide',
    other_names = '["Copper Peptide", "GHK Copper", "Glycyl-L-histidyl-L-lysine"]'::jsonb,
    hidden_names = '["ghkcu", "ghk cu", "copper peptide"]'::jsonb,
    properties = '{"molecular_formula": "C14H24N6O4Cu", "molecular_weight": "343.92 g/mol", "amino_acid_sequence": "GHK", "cas_number": "49557-75-7", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, saline"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 3,
    is_active = true
WHERE slug = 'ghk-cu';

-- Fix Melanotan II
UPDATE public.products SET
    name = 'Melanotan II',
    description = 'Melanotan II is a synthetic analogue of alpha-melanocyte stimulating hormone (alpha-MSH) with demonstrated tanning and metabolic effects in preclinical research.',
    long_description = 'Melanotan II is a synthetic cyclic heptapeptide analogue of alpha-melanocyte stimulating hormone (alpha-MSH). It acts as a non-selective agonist at melanocortin receptors MC1R, MC3R, MC4R, and MC5R. The peptide demonstrates potent melanogenic activity, stimulating eumelanin synthesis through activation of tyrosinase expression. Beyond pigmentation, Melanotan II has shown effects on appetite suppression, sexual function, and energy metabolism through central melanocortin signalling pathways. Research indicates dose-dependent efficacy in UV-independent tanning responses and potential applications in metabolic syndrome investigation.',
    category = 'ACTH Fragment Analogue',
    other_names = '["MT-2", "Melanotan2", "α-MSH analogue"]'::jsonb,
    hidden_names = '["melanotan2", "mtii", "ac-nle-cyclo[d-asp-pro-d-trp-phe-lys-nh2]"]'::jsonb,
    properties = '{"molecular_formula": "C50H69N15O9", "molecular_weight": "1024.18 g/mol", "amino_acid_sequence": "Ac-Nle-cyclo[Asp-His-D-Phe-Arg-Trp-Lys]-NH2", "cas_number": "121062-08-6", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 4,
    is_active = true
WHERE slug = 'melanotan-ii';

-- Fix CJC-1295
UPDATE public.products SET
    name = 'CJC-1295',
    description = 'CJC-1295 is a synthetic analogue of growth hormone releasing hormone (GHRH) modified to extend its plasma half-life for sustained growth hormone stimulation.',
    long_description = 'CJC-1295 is a synthetic peptide analogue of growth hormone releasing hormone, modified to increase its half-life in vivo. The peptide contains four amino acid substitutions at positions 2, 8, 13, and 15 compared to native GHRH(1-29), conferring resistance to DPP-IV degradation. CJC-1295 acts on the anterior pituitary somatotroph cells via GHRH receptors, stimulating pulsatile growth hormone release. The modified peptide demonstrates a plasma half-life of approximately 6-8 hours compared to minutes for native GHRH. Preclinical studies show sustained elevation of IGF-1 levels and promotion of slow-wave sleep patterns.',
    category = 'GHRH Analogue — DAC-Modified',
    other_names = '["Mod GRF 1-29", "CJC1295", "DAC-modified GRF"]'::jsonb,
    hidden_names = '["cjc1295", "mod grf", "dac"]'::jsonb,
    properties = '{"molecular_formula": "C152H252N44O42", "molecular_weight": "3367.97 g/mol", "amino_acid_sequence": "Y-Aib-DAla-Ado-Nle-Asp-Arg-Ala-Lys-Ala-Gln-Lys-Lys-Lys-Ala-Pro-Val-Lys-Leu-Tyr-Ado", "cas_number": "863288-34-8", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 5,
    is_active = true
WHERE slug = 'cjc-1295';

-- Fix Ipamorelin
UPDATE public.products SET
    name = 'Ipamorelin',
    description = 'Ipamorelin is a synthetic pentapeptide growth hormone secretagogue that selectively stimulates growth hormone release without significantly affecting cortisol or prolactin.',
    long_description = 'Ipamorelin is a synthetic pentapeptide (Aib-His-D-2-Nal-D-Phe-Lys-NH2) that functions as a selective growth hormone secretagogue. It binds to the ghrelin receptor (GHS-R1a) on pituitary somatotroph cells, stimulating pulsatile growth hormone release. Unlike earlier growth hormone secretagogues, Ipamorelin demonstrates selectivity for GH release without significant elevation of cortisol, prolactin, ACTH, or aldosterone levels. Research indicates dose-dependent stimulation of insulin-like growth factor 1 (IGF-1) production and potential applications in growth hormone deficiency investigation. The peptide exhibits a plasma half-life of approximately 2 hours.',
    category = 'GHS-R1a Agonist',
    other_names = '["GH releasing peptide", "GHRP-6 analogue"]'::jsonb,
    hidden_names = '["ipamorelin", "ghs-r1a", "aib-his-d-2-nal-d-phe-lys"]'::jsonb,
    properties = '{"molecular_formula": "C38H49N9O5", "molecular_weight": "711.85 g/mol", "amino_acid_sequence": "Aib-His-D-2-Nal-D-Phe-Lys-NH2", "cas_number": "170851-70-4", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 6,
    is_active = true
WHERE slug = 'ipamorelin';

-- Fix PT-141
UPDATE public.products SET
    name = 'PT-141',
    description = 'PT-141 (Bremelanotide) is a synthetic melanocortin analogue that acts on MC4R receptors in the central nervous system with researched applications in sexual function studies.',
    long_description = 'PT-141, also known as bremelanotide, is a synthetic peptide analogue of alpha-melanocyte stimulating hormone (alpha-MSH). It acts as a non-selective agonist at melanocortin receptors, with particular affinity for MC4R in the hypothalamus. Unlike PDE5 inhibitors, PT-141 operates through central nervous system pathways rather than peripheral vascular mechanisms. Research demonstrates activation of dopaminergic and oxytocinergic signalling cascades involved in sexual arousal. The peptide has been investigated for both male and female sexual dysfunction in clinical settings, showing efficacy independent of peripheral nitric oxide pathways.',
    category = 'ACTH Fragment Analogue',
    other_names = '["Bremelanotide", "Vyleesi", "Melanotan II fragment"]'::jsonb,
    hidden_names = '["bremelanotide", "pt141", "vyleesi"]'::jsonb,
    properties = '{"molecular_formula": "C50H68N14O10", "molecular_weight": "1025.18 g/mol", "amino_acid_sequence": "Ac-Nle-cyclo[Asp-His-D-Phe-Arg-Trp-Lys]-OH", "cas_number": "189691-08-3", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 7,
    is_active = true
WHERE slug = 'pt-141';

-- Fix Semaglutide
UPDATE public.products SET
    name = 'Semaglutide',
    description = 'Semaglutide is a long-acting GLP-1 receptor agonist with a modified peptide backbone for extended plasma duration and enhanced receptor binding affinity.',
    long_description = 'Semaglutide is a long-acting glucagon-like peptide-1 (GLP-1) receptor agonist. The peptide contains two amino acid substitutions at positions 8 (Aib) and 34 (Arg) compared to native GLP-1, conferring DPP-IV resistance. A C-18 fatty diacid chain is attached via a linker at position Lys26, enabling non-covalent albumin binding that extends the plasma half-life to approximately 165 hours. Semaglutide activates the GLP-1 receptor on pancreatic beta cells, stimulating glucose-dependent insulin secretion while suppressing glucagon release. Research demonstrates effects on appetite regulation through hypothalamic signalling and gastric emptying modulation.',
    category = 'GLP-1',
    other_names = '["Ozempic", "Rybelsus", "GLP-1 agonist"]'::jsonb,
    hidden_names = '["semaglutide", "glp1", "semaglutida"]'::jsonb,
    properties = '{"molecular_formula": "C187H291N45O59", "molecular_weight": "4113.58 g/mol", "amino_acid_sequence": "H-Aib-E-G-G-T-F-T-S-D-V-S-S-Y-L-E-G-Q-AA-E-K-F-IAW-LV-R-GR-G", "cas_number": "910463-68-2", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 8,
    is_active = true
WHERE slug = 'semaglutide';

-- Fix Tirzepatide (also fix leading space in name)
UPDATE public.products SET
    name = 'Tirzepatide',
    description = 'Tirzepatide is a dual glucose-dependent insulinotropic polypeptide (GIP) and GLP-1 receptor agonist for metabolic research applications.',
    long_description = 'Tirzepatide is a synthetic peptide that acts as a dual agonist at both the glucose-dependent insulinotropic polypeptide (GIP) and glucagon-like peptide-1 (GLP-1) receptors. The 39-amino acid peptide contains a C-20 eicosanedioic acid fatty acid moiety attached via a linker at Lys20, enabling albumin binding for extended plasma duration. Tirzepatide demonstrates balanced agonism at both receptors, with approximately 5-fold selectivity for GIP over GLP-1. Research indicates superior glycaemic control and weight reduction compared to selective GLP-1 agonists, potentially through synergistic activation of incretin signalling pathways.',
    category = 'GLP-1',
    other_names = '["GIP/GLP-1 dual agonist", "LY3209590", "Mounjaro"]'::jsonb,
    hidden_names = '["tirzepatide", "tirzepatida", "ly3209590"]'::jsonb,
    properties = '{"molecular_formula": "C225H347N51O67", "molecular_weight": "4810.53 g/mol", "amino_acid_sequence": "Y-Aib-QTFTSDYSKYL DCEVADFKGCIAENKVSFHLPNGSFSKP", "cas_number": "2023788-19-2", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 9,
    is_active = true
WHERE slug = 'tirzepatide';

-- Fix KPV
UPDATE public.products SET
    name = 'KPV',
    description = 'KPV is a tripeptide (Lys-Pro-Val) derived from alpha-melanocyte stimulating hormone with researched anti-inflammatory and immunomodulatory properties.',
    long_description = 'KPV is a C-terminal tripeptide (Lys-Pro-Val) derived from alpha-melanocyte stimulating hormone (alpha-MSH). The peptide demonstrates anti-inflammatory activity through modulation of NF-kB signalling pathways and inhibition of pro-inflammatory cytokine production. Research indicates effects on intestinal epithelial cell tight junction integrity and mucosal barrier function. KPV acts through melanocortin receptors, particularly MC1R, to regulate inflammatory responses in both immune and epithelial cells. Preclinical studies have investigated its potential in inflammatory bowel disease models and dermal inflammation.',
    category = 'Endogenous Nonapeptide',
    other_names = '["Lys-Pro-Val", "alpha-MSH fragment", "melanocortin fragment"]'::jsonb,
    hidden_names = '["kpv", "lys-pro-val", "alphamsh fragment"]'::jsonb,
    properties = '{"molecular_formula": "C16H30N4O4", "molecular_weight": "342.43 g/mol", "amino_acid_sequence": "KPV", "cas_number": "74856-59-8", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, PBS"}'::jsonb,
    purity_label = '>=98%',
    popularity_rank = 10,
    is_active = true
WHERE slug = 'kpv';

-- Fix variant prices to match original product data
-- BPC-157: £29.99 base
UPDATE public.product_variants SET price = 29.99 WHERE sku = 'bpc-157-5mg';
UPDATE public.product_variants SET price = 49.99 WHERE sku = 'bpc-157-10mg';
UPDATE public.product_variants SET price = 99.99 WHERE sku = 'bpc-157-25mg';
UPDATE public.product_variants SET price = 179.99 WHERE sku = 'bpc-157-50mg';

-- TB-500: £34.99 base
UPDATE public.product_variants SET price = 34.99 WHERE sku = 'tb-500-5mg';
UPDATE public.product_variants SET price = 59.99 WHERE sku = 'tb-500-10mg';
UPDATE public.product_variants SET price = 109.99 WHERE sku = 'tb-500-25mg';
UPDATE public.product_variants SET price = 199.99 WHERE sku = 'tb-500-50mg';

-- GHK-Cu: £24.99 base
UPDATE public.product_variants SET price = 24.99 WHERE sku = 'ghk-cu-5mg';
UPDATE public.product_variants SET price = 44.99 WHERE sku = 'ghk-cu-10mg';
UPDATE public.product_variants SET price = 89.99 WHERE sku = 'ghk-cu-25mg';
UPDATE public.product_variants SET price = 169.99 WHERE sku = 'ghk-cu-50mg';

-- Melanotan II: £27.99 base
UPDATE public.product_variants SET price = 27.99 WHERE sku = 'melanotan-ii-5mg';
UPDATE public.product_variants SET price = 47.99 WHERE sku = 'melanotan-ii-10mg';
UPDATE public.product_variants SET price = 94.99 WHERE sku = 'melanotan-ii-25mg';
UPDATE public.product_variants SET price = 174.99 WHERE sku = 'melanotan-ii-50mg';

-- CJC-1295: £32.99 base
UPDATE public.product_variants SET price = 32.99 WHERE sku = 'cjc-1295-5mg';
UPDATE public.product_variants SET price = 54.99 WHERE sku = 'cjc-1295-10mg';
UPDATE public.product_variants SET price = 104.99 WHERE sku = 'cjc-1295-25mg';
UPDATE public.product_variants SET price = 189.99 WHERE sku = 'cjc-1295-50mg';

-- Ipamorelin: £29.99 base
UPDATE public.product_variants SET price = 29.99 WHERE sku = 'ipamorelin-5mg';
UPDATE public.product_variants SET price = 49.99 WHERE sku = 'ipamorelin-10mg';
UPDATE public.product_variants SET price = 99.99 WHERE sku = 'ipamorelin-25mg';
UPDATE public.product_variants SET price = 179.99 WHERE sku = 'ipamorelin-50mg';

-- PT-141: £31.99 base
UPDATE public.product_variants SET price = 31.99 WHERE sku = 'pt-141-5mg';
UPDATE public.product_variants SET price = 52.99 WHERE sku = 'pt-141-10mg';
UPDATE public.product_variants SET price = 102.99 WHERE sku = 'pt-141-25mg';
UPDATE public.product_variants SET price = 184.99 WHERE sku = 'pt-141-50mg';

-- Semaglutide: £44.99 base
UPDATE public.product_variants SET price = 44.99 WHERE sku = 'semaglutide-5mg';
UPDATE public.product_variants SET price = 74.99 WHERE sku = 'semaglutide-10mg';
UPDATE public.product_variants SET price = 139.99 WHERE sku = 'semaglutide-25mg';
UPDATE public.product_variants SET price = 249.99 WHERE sku = 'semaglutide-50mg';

-- Tirzepatide: £49.99 base
UPDATE public.product_variants SET price = 49.99 WHERE sku = 'tirzepatide-5mg';
UPDATE public.product_variants SET price = 84.99 WHERE sku = 'tirzepatide-10mg';
UPDATE public.product_variants SET price = 154.99 WHERE sku = 'tirzepatide-25mg';
UPDATE public.product_variants SET price = 279.99 WHERE sku = 'tirzepatide-50mg';

-- KPV: £22.99 base
UPDATE public.product_variants SET price = 22.99 WHERE sku = 'kpv-5mg';
UPDATE public.product_variants SET price = 39.99 WHERE sku = 'kpv-10mg';
UPDATE public.product_variants SET price = 79.99 WHERE sku = 'kpv-25mg';
UPDATE public.product_variants SET price = 149.99 WHERE sku = 'kpv-50mg';

-- Update min_price on products from their cheapest active variant
UPDATE public.products p
SET min_price = (
    SELECT COALESCE(MIN(pv.price), 0)
    FROM public.product_variants pv
    WHERE pv.product_id = p.id AND pv.is_active = true
);
