-- Content blocks slice 3: block library breadth.
-- New types: image_banner, feature_grid, faq.
-- Payloads validated in Rust (keel-compliance pattern: admin boundary).

ALTER TABLE content_blocks DROP CONSTRAINT content_blocks_block_type_check;
ALTER TABLE content_blocks ADD CONSTRAINT content_blocks_block_type_check
    CHECK (block_type IN (
        'hero', 'rich_text', 'cta', 'product_grid', 'testimonials',
        'image_banner', 'feature_grid', 'faq'
    ));
