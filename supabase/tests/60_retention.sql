-- Audit retention: old rows go, recent rows stay, nobody but the relay can run it, and it will not
-- delete everything by accident.
begin;

insert into auth.users (id, email) values
  ('00000000-0000-0000-0000-00000000000a', 'a@example.com'),
  ('00000000-0000-0000-0000-00000000000b', 'b@example.com');

do $$
declare
  a constant uuid := '00000000-0000-0000-0000-00000000000a';
  b constant uuid := '00000000-0000-0000-0000-00000000000b';
  gone bigint;
begin
  insert into public.audit_log (user_id, command_id, kind, ok, ts) values
    (a, 'old-a', 'stop', true, now() - interval '100 days'),
    (b, 'old-b', 'kill', true, now() - interval '91 days'),
    (a, 'edge',  'stop', true, now() - interval '89 days'),
    (a, 'new-a', 'stop', true, now() - interval '1 day'),
    (b, 'new-b', 'deny', false, now());

  perform t.as_service();
  gone := public.purge_audit(90);
  perform t.is(gone, 2::bigint, 'rows older than the limit are removed, for every user');
  perform t.as_super();
  perform t.is((select count(*)::int from public.audit_log where command_id in ('edge', 'new-a', 'new-b')), 3, 'newer rows stay');
  perform t.is((select count(*)::int from public.audit_log where command_id like 'old-%'), 0, 'older rows are gone');

  perform t.as_service();
  perform t.is(public.purge_audit(90), 0::bigint, 'running it again removes nothing more');

  perform t.throws('select public.purge_audit(6)', '22023', 'fewer than seven days is refused');
  perform t.throws('select public.purge_audit(0)', '22023', 'zero days is refused, not "everything"');
  perform t.throws('select public.purge_audit(null)', '22023', 'no number is refused');
  perform t.as_super();
  perform t.is((select count(*)::int from public.audit_log), 3, 'and the refusals deleted nothing');

  perform t.as_user(a);
  perform t.throws('select public.purge_audit(90)', '42501', 'a user cannot purge the log');
  perform t.as_anon();
  perform t.throws('select public.purge_audit(90)', '42501', 'anon cannot purge the log');
end $$;

rollback;
