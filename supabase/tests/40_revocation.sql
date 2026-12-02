-- Revoking a computer: the owner can, nobody else can, it takes effect at once, and it sticks.
begin;

insert into auth.users (id, email) values
  ('00000000-0000-0000-0000-00000000000a', 'a@example.com'),
  ('00000000-0000-0000-0000-00000000000b', 'b@example.com');

do $$
declare
  a constant uuid := '00000000-0000-0000-0000-00000000000a';
  b constant uuid := '00000000-0000-0000-0000-00000000000b';
  tok constant text := repeat('5a', 32);
  r record;
  did uuid;
  found int;
begin
  -- A paired computer, the real way.
  perform t.as_user(a);
  select * into r from public.create_pairing('Laptop');
  perform t.as_service();
  did := public.redeem_pairing(encode(sha256(convert_to(r.code, 'UTF8')), 'hex'), tok);

  select count(*) into found from public.find_device(tok);
  perform t.is(found, 1, 'the relay finds a live device by its token hash');
  perform t.is((select user_id from public.find_device(tok)), a, 'and learns whose it is');
  select count(*) into found from public.find_device(repeat('9', 64));
  perform t.is(found, 0, 'an unknown token finds nothing');

  perform t.as_user(a);
  perform t.throws(format('select * from public.find_device(%L)', tok), '42501', 'a user cannot do the relay''s lookup');
  perform t.as_anon();
  perform t.throws(format('select * from public.find_device(%L)', tok), '42501', 'anon cannot do the relay''s lookup');
  perform t.throws(format('select public.revoke_device(%L)', did), '42501', 'anon cannot revoke');

  -- Someone else cannot revoke it.
  perform t.as_user(b);
  perform t.is(public.revoke_device(did), false, 'another user''s revoke does nothing');
  perform t.as_service();
  select count(*) into found from public.find_device(tok);
  perform t.is(found, 1, 'and the device still works');

  -- The owner can; the token dies at once.
  perform t.as_user(a);
  perform t.is(public.revoke_device(did), true, 'the owner can revoke');
  perform t.ok((select revoked_at is not null from public.devices where id = did), 'the device is marked revoked');
  perform t.as_service();
  select count(*) into found from public.find_device(tok);
  perform t.is(found, 0, 'the relay no longer finds it: the token is dead');
  perform t.is((select count(*)::int from public.device_secrets where device_id = did), 0, 'its token hash is deleted');

  -- It cannot be brought back, and nothing new can be attached to it.
  perform t.as_user(a);
  perform t.throws(format('update public.devices set revoked_at = null where id = %L', did), '42501', 'a user cannot un-revoke');
  perform t.is(public.revoke_device(did), true, 'revoking twice is harmless');
  perform t.throws(format('insert into public.projects (user_id, device_id, name) values (%L, %L, ''late'')', a, did),
                   '42501', 'a project cannot be added to a revoked device');
  perform t.is(public.revoke_device(gen_random_uuid()), false, 'revoking something that does not exist reports false');

  perform t.as_anon();
  perform t.throws(format('select public.revoke_device(%L)', did), '42501', 'anon still cannot call revoke');

  -- Two layers: even if a token hash somehow outlived the revoke, the lookup refuses a revoked
  -- device (here: marked revoked by hand, secret left in place).
  perform t.as_super();
  insert into public.devices (id, user_id, name, revoked_at)
    values ('c0000000-0000-0000-0000-0000000000d3', a, 'marked only', now());
  insert into public.device_secrets (device_id, token_hash)
    values ('c0000000-0000-0000-0000-0000000000d3', repeat('7b', 32));
  perform t.as_service();
  select count(*) into found from public.find_device(repeat('7b', 32));
  perform t.is(found, 0, 'a revoked device is refused by the lookup even if its token hash is still stored');
end $$;

rollback;
