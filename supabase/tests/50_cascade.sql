-- Deleting a user removes everything of theirs, and nothing of anyone else's.
begin;

insert into auth.users (id, email) values
  ('00000000-0000-0000-0000-00000000000a', 'a@example.com'),
  ('00000000-0000-0000-0000-00000000000b', 'b@example.com');

do $$
declare
  a constant uuid := '00000000-0000-0000-0000-00000000000a';
  b constant uuid := '00000000-0000-0000-0000-00000000000b';
  who uuid;
  tbl text;
  r record;
  did uuid;
begin
  foreach who in array array[a, b] loop
    perform t.as_user(who);
    select * into r from public.create_pairing('d-' || left(who::text, 3));
    perform t.as_service();
    did := public.redeem_pairing(encode(sha256(convert_to(r.code, 'UTF8')), 'hex'), encode(sha256(convert_to(who::text, 'UTF8')), 'hex'));
    insert into public.projects (user_id, device_id, name) values (who, did, 'p');
    insert into public.audit_log (user_id, device_id, command_id, kind, ok) values (who, did, 'c', 'stop', true);
    perform t.as_user(who);
    perform * from public.create_pairing('waiting');
  end loop;

  perform t.as_super();
  delete from auth.users where id = a;

  foreach tbl in array array['profiles', 'devices', 'pairings', 'projects', 'audit_log'] loop
    execute format('select count(*) from public.%I where %I = $1', tbl, case when tbl = 'profiles' then 'id' else 'user_id' end)
      into r using a;
    perform t.is(r.count::int, 0, format('no %s row of the deleted user remains', tbl));
  end loop;
  perform t.is((select count(*)::int from public.device_secrets s join public.devices d on d.id = s.device_id where d.user_id = a), 0,
               'no device secret of the deleted user remains');
  perform t.is((select count(*)::int from public.device_secrets), 1, 'the other user''s device secret is untouched');
  perform t.is((select count(*)::int from public.pairing_secrets), 2, 'and their pairing secrets (the used one and the waiting one)');
  perform t.is((select count(*)::int from public.projects where user_id = b), 1, 'the other user''s project is untouched');
  perform t.is((select count(*)::int from public.audit_log where user_id = b), 1, 'and their audit log');
end $$;

rollback;
