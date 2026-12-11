-- Set stock for products that were inserted via the old peptide-web migration
-- and currently have stock=0

-- Semax: 10mg (single variant)
UPDATE product_variants SET stock = 50
WHERE id = 'a9cb695a-22b5-4c4f-b181-a30f2c571190' AND stock = 0;

-- Selank: 10mg (single variant)
UPDATE product_variants SET stock = 50
WHERE id = '41b869f5-69b8-49f0-966e-fb91166ad798' AND stock = 0;

-- Porcine Brain-Derived Peptide Mixture: 10ml (single variant)
UPDATE product_variants SET stock = 25
WHERE id = 'bdf172d2-1eb3-47f8-876e-72e6c9101996' AND stock = 0;

-- DSIP: 5mg, 10mg
UPDATE product_variants SET stock = 30
WHERE id = '79785680-09a9-4e3a-9140-cd9bb264cf4e' AND stock = 0;
UPDATE product_variants SET stock = 30
WHERE id = '88eddea4-9dcc-455f-86e1-cabb5e9bab26' AND stock = 0;

-- Ipamorelin: 10mg
UPDATE product_variants SET stock = 50
WHERE id = 'e92d0416-9fb2-4a5f-a507-3f4f72c4d5dc' AND stock = 0;

-- CJC-1295 (no DAC): 10mg, 20mg
UPDATE product_variants SET stock = 50
WHERE id = 'e74ee877-bac0-4a5d-8c0f-05ef14e253c3' AND stock = 0;
UPDATE product_variants SET stock = 30
WHERE id = '978dcf7b-6c28-44e7-8fb0-1b932ceabaf5' AND stock = 0;

-- TB-500: 5mg, 10mg
UPDATE product_variants SET stock = 50
WHERE id = 'c5fdd783-6403-45c8-9c5a-032802046557' AND stock = 0;
UPDATE product_variants SET stock = 50
WHERE id = '9b00a7bb-96a8-4bcb-9eb5-106cb183342a' AND stock = 0;
