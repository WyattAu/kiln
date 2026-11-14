-- Content blocks slice 2: widen block_type for product_grid and
-- testimonials (the Rust validation already accepted them; the DB
-- CHECK did not - found by live device testing).

ALTER TABLE content_blocks DROP CONSTRAINT content_blocks_block_type_check;
ALTER TABLE content_blocks ADD CONSTRAINT content_blocks_block_type_check
    CHECK (block_type IN ('hero', 'rich_text', 'cta', 'product_grid', 'testimonials'));
