-- Set admin user password to Admin123!
-- This runs on every startup and is idempotent.
UPDATE users
SET password_hash = '$argon2id$v=19$m=19456,t=2,p=1$OdW7glXNXMwXto3/SJgsOA$E/gKm7ER0ITxOONwL1gT8DEwppnKFSEt6zFgnw/lcAs',
    updated_at = now()
WHERE email = 'admin@kingstonpeptides.com' AND role = 'admin';
