-- Payment-method type on Stripe payments (wallets + APM disclosure).
--
-- With automatic_payment_methods enabled, a Stripe intent can settle as
-- card, apple_pay, google_pay, link, alipay, wechat_pay, paypal,
-- pay-by-bank, etc. The card_brand/card_last4 columns only describe the
-- card case; this column records WHICH method settled so the admin
-- payments list is honest for every rail. NULL = legacy row (pre-column
-- rows are all card-flow).

ALTER TABLE public.stripe_payments
    ADD COLUMN IF NOT EXISTS payment_method_type TEXT;
