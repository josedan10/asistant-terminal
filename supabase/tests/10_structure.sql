-- Properties of the whole schema, so a table or function added later cannot quietly skip them.
begin;

select t.ok(
  not exists (
    select 1 from pg_class c join pg_namespace n on n.oid = c.relnamespace
     where n.nspname = 'public' and c.relkind = 'r' and not c.relrowsecurity),
  'row level security is on for every table in public');

select t.ok(
  not exists (
    select 1 from information_schema.role_table_grants
     where grantee = 'anon' and table_schema = 'public'),
  'anon holds no privilege on any public table');

select t.ok(
  not exists (
    select 1 from information_schema.role_table_grants
     where grantee = 'authenticated' and table_schema = 'public'
       and table_name in ('device_secrets', 'pairing_secrets')),
  'signed-in users hold no privilege on the secret tables');

select t.ok(
  not exists (
    select 1 from information_schema.role_table_grants
     where grantee = 'authenticated' and table_schema = 'public'
       and table_name in ('devices', 'pairings', 'audit_log', 'profiles')
       and privilege_type in ('INSERT', 'DELETE', 'TRUNCATE', 'REFERENCES', 'TRIGGER')),
  'signed-in users cannot insert into or delete from the security tables directly');

select t.ok(
  not exists (
    select 1 from information_schema.role_table_grants
     where grantee = 'authenticated' and table_schema = 'public'
       and privilege_type in ('TRUNCATE', 'REFERENCES', 'TRIGGER')),
  'signed-in users hold no truncate, references or trigger privilege anywhere');

select t.ok(
  not exists (
    select 1 from pg_proc p join pg_namespace n on n.oid = p.pronamespace
     where n.nspname = 'public' and p.prosecdef
       and not exists (select 1 from unnest(coalesce(p.proconfig, '{}')) c where c like 'search_path=%')),
  'every security definer function pins its search_path');

select t.ok(
  not exists (
    select 1 from pg_proc p join pg_namespace n on n.oid = p.pronamespace
     where n.nspname = 'public' and has_function_privilege('anon', p.oid, 'execute')),
  'anon can execute no function in public');

select t.ok(
  not exists (
    select 1 from pg_proc p join pg_namespace n on n.oid = p.pronamespace
     where n.nspname = 'public' and p.proname in ('redeem_pairing', 'find_device', 'purge_pairings', 'purge_audit')
       and has_function_privilege('authenticated', p.oid, 'execute')),
  'only the relay can redeem a pairing, look a device up, or purge pairings and the audit log');

select t.ok(
  (select count(*) from pg_class c join pg_namespace n on n.oid = c.relnamespace
    where n.nspname = 'public' and c.relkind = 'r') = 7,
  'the schema has exactly the seven expected tables (add tests with any new one)');

rollback;
