-- Two users, one of everything each. Each sees and changes only their own; anon sees nothing.
begin;

insert into auth.users (id, email) values
  ('00000000-0000-0000-0000-00000000000a', 'a@example.com'),
  ('00000000-0000-0000-0000-00000000000b', 'b@example.com');
insert into public.devices (id, user_id, name) values
  ('a0000000-0000-0000-0000-0000000000d1', '00000000-0000-0000-0000-00000000000a', 'A mac'),
  ('b0000000-0000-0000-0000-0000000000d2', '00000000-0000-0000-0000-00000000000b', 'B pc');
insert into public.device_secrets (device_id, token_hash) values
  ('a0000000-0000-0000-0000-0000000000d1', repeat('a', 64)),
  ('b0000000-0000-0000-0000-0000000000d2', repeat('b', 64));
insert into public.projects (user_id, device_id, name) values
  ('00000000-0000-0000-0000-00000000000a', 'a0000000-0000-0000-0000-0000000000d1', 'api'),
  ('00000000-0000-0000-0000-00000000000b', 'b0000000-0000-0000-0000-0000000000d2', 'web');
insert into public.audit_log (user_id, device_id, command_id, kind, ok) values
  ('00000000-0000-0000-0000-00000000000a', 'a0000000-0000-0000-0000-0000000000d1', 'ca', 'stop', true),
  ('00000000-0000-0000-0000-00000000000b', 'b0000000-0000-0000-0000-0000000000d2', 'cb', 'stop', true);
insert into public.pairings (id, user_id, device_name, expires_at) values
  ('a0000000-0000-0000-0000-0000000000e1', '00000000-0000-0000-0000-00000000000a', 'x', now() + interval '5 minutes'),
  ('b0000000-0000-0000-0000-0000000000e2', '00000000-0000-0000-0000-00000000000b', 'y', now() + interval '5 minutes');
insert into public.pairing_secrets (pairing_id, code_hash) values
  ('a0000000-0000-0000-0000-0000000000e1', repeat('c', 64)),
  ('b0000000-0000-0000-0000-0000000000e2', repeat('d', 64));

select t.is((select count(*)::int from public.profiles), 2, 'a profile is created for every new user');

do $$
declare
  a constant uuid := '00000000-0000-0000-0000-00000000000a';
  b constant uuid := '00000000-0000-0000-0000-00000000000b';
  tbl text;
  n int;
begin
  -- Each user sees exactly their own row in every table they may read.
  foreach tbl in array array['profiles', 'devices', 'pairings', 'projects', 'audit_log'] loop
    perform t.as_user(a);
    execute format('select count(*) from public.%I', tbl) into n;
    perform t.is(n, 1, format('user A sees one row in %s', tbl));
    perform t.as_user(b);
    execute format('select count(*) from public.%I', tbl) into n;
    perform t.is(n, 1, format('user B sees one row in %s', tbl));
  end loop;

  -- And it is theirs.
  perform t.as_user(a);
  perform t.is((select name from public.devices), 'A mac', 'user A sees only their own device');
  perform t.is((select name from public.projects), 'api', 'user A sees only their own project');
  perform t.as_user(b);
  perform t.is((select name from public.devices), 'B pc', 'user B sees only their own device');

  -- Anonymous callers are refused outright.
  perform t.as_anon();
  foreach tbl in array array['profiles', 'devices', 'pairings', 'projects', 'audit_log',
                             'device_secrets', 'pairing_secrets'] loop
    perform t.throws(format('select * from public.%I', tbl), '42501', format('anon cannot read %s', tbl));
  end loop;

  -- Signed-in users cannot read the secrets, nor the auth users.
  perform t.as_user(a);
  perform t.throws('select * from public.device_secrets', '42501', 'a user cannot read device token hashes');
  perform t.throws('select * from public.pairing_secrets', '42501', 'a user cannot read pairing code hashes');
  perform t.throws('select * from auth.users', '42501', 'a user cannot read the auth users');

  -- No direct inserts into the security tables.
  perform t.throws($q$insert into public.devices (user_id, name) values ('00000000-0000-0000-0000-00000000000a', 'sneaky')$q$, '42501', 'a user cannot create a device directly');
  perform t.throws($q$insert into public.pairings (user_id, device_name, expires_at) values ('00000000-0000-0000-0000-00000000000a', 'x', now())$q$, '42501', 'a user cannot create a pairing directly');
  perform t.throws($q$insert into public.audit_log (user_id, command_id, kind, ok) values ('00000000-0000-0000-0000-00000000000a', 'c', 'stop', true)$q$, '42501', 'a user cannot write the audit log');
  perform t.throws($q$update public.audit_log set ok = false$q$, '42501', 'a user cannot change the audit log');
  perform t.throws($q$delete from public.audit_log$q$, '42501', 'a user cannot delete from the audit log');
  perform t.throws($q$delete from public.devices$q$, '42501', 'a user cannot delete devices directly');

  -- Devices: only the name may change, and only on your own.
  update public.devices set name = 'renamed' where id = 'a0000000-0000-0000-0000-0000000000d1';
  get diagnostics n = row_count;
  perform t.is(n, 1, 'a user can rename their own device');
  update public.devices set name = 'hijack' where id = 'b0000000-0000-0000-0000-0000000000d2';
  get diagnostics n = row_count;
  perform t.is(n, 0, 'a user cannot rename another user''s device');
  perform t.throws($q$update public.devices set revoked_at = null$q$, '42501', 'revoked_at cannot be edited directly');
  perform t.throws($q$update public.devices set user_id = '00000000-0000-0000-0000-00000000000b'$q$, '42501', 'a device cannot be handed to another user');

  -- Projects: your own, on your own devices only.
  insert into public.projects (user_id, device_id, name)
    values (a, 'a0000000-0000-0000-0000-0000000000d1', 'second');
  perform t.ok(true, 'a user can add a project to their own device');
  perform t.throws($q$insert into public.projects (user_id, device_id, name) values ('00000000-0000-0000-0000-00000000000a', 'b0000000-0000-0000-0000-0000000000d2', 'onto-b')$q$, '42501', 'a project cannot be added to another user''s device');
  perform t.throws($q$insert into public.projects (user_id, device_id, name) values ('00000000-0000-0000-0000-00000000000b', 'a0000000-0000-0000-0000-0000000000d1', 'as-b')$q$, '42501', 'a project cannot be created in another user''s name');
  update public.projects set name = 'api2' where name = 'api';
  get diagnostics n = row_count;
  perform t.is(n, 1, 'a user can rename their own project');
  update public.projects set name = 'pwned' where user_id = b;
  get diagnostics n = row_count;
  perform t.is(n, 0, 'a user cannot rename another user''s project');
  delete from public.projects where user_id = b;
  get diagnostics n = row_count;
  perform t.is(n, 0, 'a user cannot delete another user''s project');
  delete from public.projects where name = 'second';
  get diagnostics n = row_count;
  perform t.is(n, 1, 'a user can delete their own project');
  perform t.throws($q$update public.projects set user_id = '00000000-0000-0000-0000-00000000000b'$q$, '42501', 'a project cannot be handed to another user');

  -- The relay sees everything (it bypasses row level security).
  perform t.as_service();
  perform t.is((select count(*)::int from public.devices), 2, 'the relay can read every device');
  perform t.is((select count(*)::int from public.device_secrets), 2, 'the relay can read the token hashes');
  insert into public.audit_log (user_id, command_id, kind, ok) values (a, 'from-relay', 'approve', true);
  perform t.ok(true, 'the relay can write the audit log');
  perform t.is((select count(*)::int from public.audit_log where user_id = a), 2, 'the relay''s entry is in the log');

  -- ...and a user sees their own new entry.
  perform t.as_user(a);
  perform t.is((select count(*)::int from public.audit_log), 2, 'a user sees their own audit entries');
  perform t.as_user(b);
  perform t.is((select count(*)::int from public.audit_log), 1, 'and not the other user''s');
end $$;

rollback;
