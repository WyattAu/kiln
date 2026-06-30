CREATE OR REPLACE FUNCTION public.products_search_vector_update() RETURNS trigger AS $$
BEGIN
  NEW.search_vector :=
    setweight(to_tsvector('english', COALESCE(NEW.name, '')), 'A') ||
    setweight(to_tsvector('english', COALESCE(NEW.description, '')), 'B') ||
    setweight(to_tsvector('english', COALESCE(NEW.short_description, '')), 'C');
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgname = 'products_search_vector_trigger') THEN
    CREATE TRIGGER products_search_vector_trigger
      BEFORE INSERT OR UPDATE OF name, description, short_description ON public.products
      FOR EACH ROW EXECUTE FUNCTION public.products_search_vector_update();
  END IF;
END
$$;

CREATE INDEX IF NOT EXISTS idx_products_search ON public.products USING GIN (search_vector);
