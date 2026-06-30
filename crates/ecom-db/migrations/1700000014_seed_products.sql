-- Seed data: Kingston Peptides product catalog
-- Migrated from peptide-web seed data

-- ============================================================================
-- PRODUCTS
-- ============================================================================

INSERT INTO public.products (id, name, slug, description, long_description, category, other_names, hidden_names, properties, min_price, purity_label, popularity_rank, is_active)
VALUES
-- 1. BPC-157
(
    'a0000000-0000-0000-0000-000000000001'::uuid,
    'BPC-157',
    'bpc-157',
    'BPC-157 (Body Protection Compound) is a synthetic peptide comprising 15 amino acids derived from a human gastric juice protein. It demonstrates regenerative properties across multiple tissue types.',
    'BPC-157 is a pentadecapeptide with the amino acid sequence GEPPPGKPADDAGLV. Originally isolated from human gastric juice, this compound has demonstrated significant regenerative capacity in preclinical studies involving tendon, muscle, ligament, and nerve tissue. BPC-157 appears to accelerate wound healing through upregulation of growth factor expression, including VEGF and eNOS. The peptide exhibits a dose-dependent effect on angiogenesis and has shown protective effects against gastrointestinal damage in animal models. Research indicates potential applications in musculoskeletal recovery, gut-brain axis modulation, and organ protection.',
    'Gastric Pentadecapeptide',
    '["Body Protection Compound", "BPC 157", "BE-157"]'::jsonb,
    '["gepppgkpaddaglv", "bpc157"]'::jsonb,
    '{"molecular_formula": "C62H98N16O22", "molecular_weight": "1419.53 g/mol", "amino_acid_sequence": "GEPPPGKPADDAGLV", "cas_number": "137525-51-0", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    29.99,
    '>=98%',
    1,
    true
),

-- 2. TB-500
(
    'a0000000-0000-0000-0000-000000000002'::uuid,
    'TB-500',
    'tb-500',
    'TB-500 (Thymosin Beta-4) is a fraction of the protein thymosin beta-4, consisting of 43 amino acids. It plays a key role in tissue regeneration, wound healing, and cell migration.',
    'TB-500 is a synthetic fragment of the naturally occurring protein thymosin beta-4, consisting of 43 amino acids from the N-terminal region. This peptide is found in virtually all human cells and plays a critical role in wound healing, tissue regeneration, and inflammatory response modulation. TB-500 promotes cell migration, proliferation, and differentiation, particularly in dermal fibroblasts and endothelial cells. Research demonstrates its involvement in angiogenesis, blood vessel formation, and the regulation of actin polymerization. Preclinical studies have shown efficacy in cardiac repair following ischemic events, as well as in corneal and spinal cord injury models.',
    'Endogenous G-Actin Sequestering Peptide',
    '["Thymosin Beta-4", "Tβ4", "TB4"]'::jsonb,
    '["thymosin beta 4", "tb500", "snkefdksslk"]'::jsonb,
    '{"molecular_formula": "C212H350N56O78S", "molecular_weight": "4921 g/mol", "amino_acid_sequence": "SDKNLKKEKVKPEITVETIQEENGTEETVIKDKESVTKRKGCPI", "cas_number": "77591-33-4", "purity": ">=97%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, PBS"}'::jsonb,
    34.99,
    '>=97%',
    2,
    true
),

-- 3. GHK-Cu
(
    'a0000000-0000-0000-0000-000000000003'::uuid,
    'GHK-Cu',
    'ghk-cu',
    'GHK-Cu (Copper Peptide) is a naturally occurring tripeptide-copper complex with regenerative and remodelling properties for skin and tissue repair.',
    'GHK-Cu is a tripeptide-copper complex that occurs naturally in human plasma, saliva, and urine. The complex consists of glycyl-L-histidyl-L-lysine chelated with copper(II) ions. GHK-Cu stimulates collagen synthesis, glycosaminoglycan production, and dermal fibroblast proliferation. It modulates extracellular matrix remodelling through regulation of metalloproteinase expression and inhibition of inflammatory cytokines. Research indicates roles in wound healing acceleration, scar remodelling, and skin rejuvenation through upregulation of decorin and downregulation of biglycan expression. The copper-coordinated form demonstrates enhanced stability and bioavailability compared to the free peptide.',
    'Copper-Binding Tripeptide',
    '["Copper Peptide", "GHK Copper", "Glycyl-L-histidyl-L-lysine"]'::jsonb,
    '["ghkcu", "ghk cu", "copper peptide"]'::jsonb,
    '{"molecular_formula": "C14H24N6O4Cu", "molecular_weight": "343.92 g/mol", "amino_acid_sequence": "GHK", "cas_number": "49557-75-7", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, saline"}'::jsonb,
    24.99,
    '>=98%',
    3,
    true
),

-- 4. Melanotan II
(
    'a0000000-0000-0000-0000-000000000004'::uuid,
    'Melanotan II',
    'melanotan-ii',
    'Melanotan II is a synthetic analogue of alpha-melanocyte stimulating hormone (alpha-MSH) with demonstrated tanning and metabolic effects in preclinical research.',
    'Melanotan II is a synthetic cyclic heptapeptide analogue of alpha-melanocyte stimulating hormone (alpha-MSH). It acts as a non-selective agonist at melanocortin receptors MC1R, MC3R, MC4R, and MC5R. The peptide demonstrates potent melanogenic activity, stimulating eumelanin synthesis through activation of tyrosinase expression. Beyond pigmentation, Melanotan II has shown effects on appetite suppression, sexual function, and energy metabolism through central melanocortin signalling pathways. Research indicates dose-dependent efficacy in UV-independent tanning responses and potential applications in metabolic syndrome investigation.',
    'ACTH Fragment Analogue',
    '["MT-2", "Melanotan2", "α-MSH analogue"]'::jsonb,
    '["melanotan2", "mtii", "ac-nle-cyclo[d-asp-pro-d-trp-phe-lys-nh2]"]'::jsonb,
    '{"molecular_formula": "C50H69N15O9", "molecular_weight": "1024.18 g/mol", "amino_acid_sequence": "Ac-Nle-cyclo[Asp-His-D-Phe-Arg-Trp-Lys]-NH2", "cas_number": "121062-08-6", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    27.99,
    '>=98%',
    4,
    true
),

-- 5. CJC-1295
(
    'a0000000-0000-0000-0000-000000000005'::uuid,
    'CJC-1295',
    'cjc-1295',
    'CJC-1295 is a synthetic analogue of growth hormone releasing hormone (GHRH) modified to extend its plasma half-life for sustained growth hormone stimulation.',
    'CJC-1295 is a synthetic peptide analogue of growth hormone releasing hormone, modified to increase its half-life in vivo. The peptide contains four amino acid substitutions at positions 2, 8, 13, and 15 compared to native GHRH(1-29), conferring resistance to DPP-IV degradation. CJC-1295 acts on the anterior pituitary somatotroph cells via GHRH receptors, stimulating pulsatile growth hormone release. The modified peptide demonstrates a plasma half-life of approximately 6-8 hours compared to minutes for native GHRH. Preclinical studies show sustained elevation of IGF-1 levels and promotion of slow-wave sleep patterns.',
    'GHRH Analogue — DAC-Modified',
    '["Mod GRF 1-29", "CJC1295", "DAC-modified GRF"]'::jsonb,
    '["cjc1295", "mod grf", "dac"]'::jsonb,
    '{"molecular_formula": "C152H252N44O42", "molecular_weight": "3367.97 g/mol", "amino_acid_sequence": "Y-Aib-DAla-Ado-Nle-Asp-Arg-Ala-Lys-Ala-Gln-Lys-Lys-Lys-Ala-Pro-Val-Lys-Leu-Tyr-Ado", "cas_number": "863288-34-8", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    32.99,
    '>=98%',
    5,
    true
),

-- 6. Ipamorelin
(
    'a0000000-0000-0000-0000-000000000006'::uuid,
    'Ipamorelin',
    'ipamorelin',
    'Ipamorelin is a synthetic pentapeptide growth hormone secretagogue that selectively stimulates growth hormone release without significantly affecting cortisol or prolactin.',
    'Ipamorelin is a synthetic pentapeptide (Aib-His-D-2-Nal-D-Phe-Lys-NH2) that functions as a selective growth hormone secretagogue. It binds to the ghrelin receptor (GHS-R1a) on pituitary somatotroph cells, stimulating pulsatile growth hormone release. Unlike earlier growth hormone secretagogues, Ipamorelin demonstrates selectivity for GH release without significant elevation of cortisol, prolactin, ACTH, or aldosterone levels. Research indicates dose-dependent stimulation of insulin-like growth factor 1 (IGF-1) production and potential applications in growth hormone deficiency investigation. The peptide exhibits a plasma half-life of approximately 2 hours.',
    'GHS-R1a Agonist',
    '["GH releasing peptide", "GHRP-6 analogue"]'::jsonb,
    '["ipamorelin", "ghs-r1a", "aib-his-d-2-nal-d-phe-lys"]'::jsonb,
    '{"molecular_formula": "C38H49N9O5", "molecular_weight": "711.85 g/mol", "amino_acid_sequence": "Aib-His-D-2-Nal-D-Phe-Lys-NH2", "cas_number": "170851-70-4", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    29.99,
    '>=98%',
    6,
    true
),

-- 7. PT-141 (Bremelanotide)
(
    'a0000000-0000-0000-0000-000000000007'::uuid,
    'PT-141',
    'pt-141',
    'PT-141 (Bremelanotide) is a synthetic melanocortin analogue that acts on MC4R receptors in the central nervous system with researched applications in sexual function studies.',
    'PT-141, also known as bremelanotide, is a synthetic peptide analogue of alpha-melanocyte stimulating hormone (alpha-MSH). It acts as a non-selective agonist at melanocortin receptors, with particular affinity for MC4R in the hypothalamus. Unlike PDE5 inhibitors, PT-141 operates through central nervous system pathways rather than peripheral vascular mechanisms. Research demonstrates activation of dopaminergic and oxytocinergic signalling cascades involved in sexual arousal. The peptide has been investigated for both male and female sexual dysfunction in clinical settings, showing efficacy independent of peripheral nitric oxide pathways.',
    'ACTH Fragment Analogue',
    '["Bremelanotide", "Vyleesi", "Melanotan II fragment"]'::jsonb,
    '["bremelanotide", "pt141", "vyleesi"]'::jsonb,
    '{"molecular_formula": "C50H68N14O10", "molecular_weight": "1025.18 g/mol", "amino_acid_sequence": "Ac-Nle-cyclo[Asp-His-D-Phe-Arg-Trp-Lys]-OH", "cas_number": "189691-08-3", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, DMSO"}'::jsonb,
    31.99,
    '>=98%',
    7,
    true
),

-- 8. Semaglutide
(
    'a0000000-0000-0000-0000-000000000008'::uuid,
    'Semaglutide',
    'semaglutide',
    'Semaglutide is a long-acting GLP-1 receptor agonist with a modified peptide backbone for extended plasma duration and enhanced receptor binding affinity.',
    'Semaglutide is a long-acting glucagon-like peptide-1 (GLP-1) receptor agonist. The peptide contains two amino acid substitutions at positions 8 (Aib) and 34 (Arg) compared to native GLP-1, conferring DPP-IV resistance. A C-18 fatty diacid chain is attached via a linker at position Lys26, enabling non-covalent albumin binding that extends the plasma half-life to approximately 165 hours. Semaglutide activates the GLP-1 receptor on pancreatic beta cells, stimulating glucose-dependent insulin secretion while suppressing glucagon release. Research demonstrates effects on appetite regulation through hypothalamic signalling and gastric emptying modulation.',
    'GLP-1',
    '["Ozempic", "Rybelsus", "GLP-1 agonist"]'::jsonb,
    '["semaglutide", "glp1", "semaglutida"]'::jsonb,
    '{"molecular_formula": "C187H291N45O59", "molecular_weight": "4113.58 g/mol", "amino_acid_sequence": "H-Aib-E-G-G-T-F-T-S-D-V-S-S-Y-L-E-G-Q-AA-E-K-F-IAW-LV-R-GR-G", "cas_number": "910463-68-2", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    44.99,
    '>=98%',
    8,
    true
),

-- 9. Tirzepatide
(
    'a0000000-0000-0000-0000-000000000009'::uuid,
    'Tirzepatide',
    'tirzepatide',
    'Tirzepatide is a dual glucose-dependent insulinotropic polypeptide (GIP) and GLP-1 receptor agonist for metabolic research applications.',
    'Tirzepatide is a synthetic peptide that acts as a dual agonist at both the glucose-dependent insulinotropic polypeptide (GIP) and glucagon-like peptide-1 (GLP-1) receptors. The 39-amino acid peptide contains a C-20 eicosanedioic acid fatty acid moiety attached via a linker at Lys20, enabling albumin binding for extended plasma duration. Tirzepatide demonstrates balanced agonism at both receptors, with approximately 5-fold selectivity for GIP over GLP-1. Research indicates superior glycaemic control and weight reduction compared to selective GLP-1 agonists, potentially through synergistic activation of incretin signalling pathways.',
    'GLP-1',
    '["GIP/GLP-1 dual agonist", "LY3209590", "Mounjaro"]'::jsonb,
    '["tirzepatide", "tirzepatida", "ly3209590"]'::jsonb,
    '{"molecular_formula": "C225H347N51O67", "molecular_weight": "4810.53 g/mol", "amino_acid_sequence": "Y-Aib-QTFTSDYSKYL DCEVADFKGCIAENKVSFHLPNGSFSKP", "cas_number": "2023788-19-2", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    49.99,
    '>=98%',
    9,
    true
),

-- 10. KPV
(
    'a0000000-0000-0000-0000-000000000010'::uuid,
    'KPV',
    'kpv',
    'KPV is a tripeptide (Lys-Pro-Val) derived from alpha-melanocyte stimulating hormone with researched anti-inflammatory and immunomodulatory properties.',
    'KPV is a C-terminal tripeptide (Lys-Pro-Val) derived from alpha-melanocyte stimulating hormone (alpha-MSH). The peptide demonstrates anti-inflammatory activity through modulation of NF-kB signalling pathways and inhibition of pro-inflammatory cytokine production. Research indicates effects on intestinal epithelial cell tight junction integrity and mucosal barrier function. KPV acts through melanocortin receptors, particularly MC1R, to regulate inflammatory responses in both immune and epithelial cells. Preclinical studies have investigated its potential in inflammatory bowel disease models and dermal inflammation.',
    'Endogenous Nonapeptide',
    '["Lys-Pro-Val", "alpha-MSH fragment", "melanocortin fragment"]'::jsonb,
    '["kpv", "lys-pro-val", "alphamsh fragment"]'::jsonb,
    '{"molecular_formula": "C16H30N4O4", "molecular_weight": "342.43 g/mol", "amino_acid_sequence": "KPV", "cas_number": "74856-59-8", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, PBS"}'::jsonb,
    22.99,
    '>=98%',
    10,
    true
),

-- 11. Retatrutide
(
    'a0000000-0000-0000-0000-000000000011'::uuid,
    'Retatrutide',
    'retatrutide',
    'Retatrutide is a triple agonist peptide targeting GLP-1, GIP, and glucagon receptors for advanced metabolic research.',
    'Retatrutide is a novel triple agonist peptide that simultaneously activates GLP-1, GIP, and glucagon receptors. This 39-amino acid peptide contains a C-20 fatty diacid moiety for albumin binding and extended plasma half-life. The balanced triple-receptor agonism produces synergistic effects on energy expenditure, appetite suppression, and hepatic lipid metabolism. Research demonstrates superior weight reduction compared to dual agonists, with additional benefits on hepatic steatosis through glucagon receptor activation. The peptide represents the next generation of incretin-based therapeutics for metabolic disease investigation.',
    'GLP-1',
    '["Triple agonist", "GLP-1/GIP/GCG", "LY3437943"]'::jsonb,
    '["retatrutide", "retatrutida", "triple agonist"]'::jsonb,
    '{"molecular_formula": "C220H340N48O64", "molecular_weight": "4681.42 g/mol", "amino_acid_sequence": "Y-Aib-QTFTSDYSKYLDCQVAEFKGCIAENKVSFHLPNGSFSKP", "cas_number": "254328-47-7", "purity": ">=98%", "form": "Lyophilized powder", "storage": "-20°C", "solubility": "Water, acetic acid"}'::jsonb,
    54.99,
    '>=98%',
    11,
    true
)

ON CONFLICT (slug) DO NOTHING;

-- ============================================================================
-- PRODUCT VARIANTS (standard mass-based variants per product)
-- ============================================================================

-- Helper: We use product slug to resolve product_id via subquery
DO $$
DECLARE
    prod RECORD;
    variant_masses INT[] := ARRAY[5, 10, 25, 50];
    mass INT;
    base_prices DECIMAL[] := ARRAY[29.99, 49.99, 99.99, 179.99];
    price_idx INT;
BEGIN
    FOR prod IN SELECT id, slug FROM public.products LOOP
        FOR i IN 1..array_length(variant_masses, 1) LOOP
            mass := variant_masses[i];
            price_idx := i;

            INSERT INTO public.product_variants (
                product_id, name, sku, price, stock, mass, is_active
            ) VALUES (
                prod.id,
                mass || 'mg',
                prod.slug || '-' || mass || 'mg',
                base_prices[price_idx],
                CASE
                    WHEN mass <= 10 THEN 150
                    WHEN mass <= 25 THEN 100
                    ELSE 50
                END,
                mass,
                true
            ) ON CONFLICT (sku) DO NOTHING;
        END LOOP;
    END LOOP;
END $$;

-- ============================================================================
-- UPDATE product min_price from cheapest variant
-- ============================================================================

UPDATE public.products p
SET min_price = (
    SELECT COALESCE(MIN(pv.price), 0)
    FROM public.product_variants pv
    WHERE pv.product_id = p.id AND pv.is_active = true
);
