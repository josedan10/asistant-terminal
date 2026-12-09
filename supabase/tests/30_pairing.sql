-- Pairing a new computer: a one-time code, shown once, stored only as a hash; five minutes; one
-- use; only the relay can redeem it.
begin;

insert into auth.users (id, email) values
  ('00000000-0000-0000-0000-00000000000a', 'a@example.com'),
  ('00000000-0000-0000-0000-00000000000b', 'b@example.com');

do $$
declare
  a constant uuid := '00000000-0000-0000-0000-00000000000a';
  b constant uuid := '00000000-0000-0000-0000-00000000000b';
  r record;
  chash text;
  thash constant text := repeat('1f', 32);
  did uuid;
  n int;
begin
  -- Only signed-in users can start a pairing.
  perform t.as_anon();
  perform t.throws($q$select * from public.create_pairing('x')$q$, '42501', 'anon cannot start a pairing');
  perform t.as_service();
  -- The platform's default grants let the relay call it; the function itself refuses without a user.
  perform t.throws($q$select * from public.create_pairing('x')$q$, '28000', 'the relay cannot start a pairing: the function needs a signed-in user');

  perform t.as_user(a);
  select * into r from public.create_pairing('Work Mac');
  perform t.ok(r.code ~ '^rkp_[0-9a-f]{64}$', 'the code is rkp_ plus 64 hex digits (244 random bits)');
  perform t.ok(r.expires_at > now() + interval '4 minutes 59 seconds' and r.expires_at <= now() + interval '5 minutes',
               'it expires in five minutes');
  perform t.is((select count(*)::int from public.pairings), 1, 'the owner sees the pairing');
  perform t.is((select device_name from public.pairings), 'Work Mac', 'with the name given');
  perform t.ok((select p.expires_at = p.created_at + interval '5 minutes'
                  and p.expires_at = r.expires_at
                from public.pairings p where p.id = r.pairing_id),
               'the stored deadline is exactly five minutes after creation and matches the response');
  chash := encode(sha256(convert_to(r.code, 'UTF8')), 'hex');

  perform t.as_user(b);
  perform t.is((select count(*)::int from public.pairings), 0, 'another user does not see it');

  -- The code itself is stored nowhere.
  perform t.as_super();
  perform t.is((select count(*)::int from public.pairing_secrets s where s.code_hash = chash), 1,
               'only the sha256 of the code is stored');
  perform t.is((select count(*)::int from public.pairing_secrets s where s.code_hash = r.code), 0,
               'the code itself is not in the secrets table');
  perform t.is((select count(*)::int from public.pairings p where row_to_json(p)::text like '%' || r.code || '%'), 0,
               'the code is not in the pairings table');
  perform t.is((select count(*)::int from public.pairing_secrets s where row_to_json(s)::text like '%' || r.code || '%'), 0,
               'nor anywhere in the secrets row');

  -- Only the relay can redeem.
  perform t.as_user(a);
  perform t.throws(format('select public.redeem_pairing(%L, %L)', chash, thash), '42501', 'a signed-in user cannot redeem');
  perform t.as_anon();
  perform t.throws(format('select public.redeem_pairing(%L, %L)', chash, thash), '42501', 'anon cannot redeem');

  -- Redeeming creates the device for the right user, with only the token hash stored.
  perform t.as_service();
  did := public.redeem_pairing(chash, thash);
  perform t.ok(did is not null, 'the relay can redeem a valid code');
  perform t.is((select user_id from public.devices where id = did), a, 'the new device belongs to the user who made the pairing');
  perform t.is((select name from public.devices where id = did), 'Work Mac', 'and carries the name from the pairing');
  perform t.is((select s.token_hash from public.device_secrets s where s.device_id = did), thash, 'its token hash is stored');
  perform t.ok((select used_at is not null from public.pairings), 'the pairing is marked used');

  -- Single use.
  perform t.throws(format('select public.redeem_pairing(%L, %L)', chash, repeat('2e', 32)), '28000', 'a code works once');
  perform t.is((select count(*)::int from public.devices), 1, 'and the second try made no device');

  -- A code nobody made, and an expired one.
  perform t.throws(format('select public.redeem_pairing(%L, %L)', repeat('0', 64), repeat('3d', 32)), '28000', 'an unknown code is refused');
  perform t.as_user(a);
  select * into r from public.create_pairing('Late');
  perform t.as_super();
  update public.pairings set expires_at = now() - interval '1 second' where device_name = 'Late';
  perform t.as_service();
  perform t.throws(format('select public.redeem_pairing(%L, %L)', encode(sha256(convert_to(r.code, 'UTF8')), 'hex'), repeat('4c', 32)),
                   '28000', 'an expired code is refused');
  perform t.as_super();
  update public.pairings set expires_at = now() where id = r.pairing_id;
  perform t.as_service();
  perform t.throws(format('select public.redeem_pairing(%L, %L)', encode(sha256(convert_to(r.code, 'UTF8')), 'hex'), repeat('4c', 32)),
                   '28000', 'a code is refused at its exact deadline');
  perform t.is((select count(*)::int from public.devices), 1, 'unknown and expired codes create no devices');

  -- The same token hash cannot be used for two devices.
  perform t.as_user(a);
  select * into r from public.create_pairing('Second');
  perform t.as_service();
  perform t.throws(format('select public.redeem_pairing(%L, %L)', encode(sha256(convert_to(r.code, 'UTF8')), 'hex'), thash),
                   '23505', 'a token hash can belong to one device only');

  -- Bad names, and a cap on waiting pairings.
  perform t.as_user(b);
  perform t.throws($q$select * from public.create_pairing('')$q$, '22023', 'a pairing needs a name');
  perform t.throws(format('select * from public.create_pairing(%L)', repeat('n', 65)), '22023', 'and a short one');
  for i in 1..5 loop
    perform * from public.create_pairing('b' || i);
  end loop;
  perform t.throws($q$select * from public.create_pairing('one too many')$q$, '54000', 'at most five pairings can wait at once');
  perform t.as_user(a);
  perform * from public.create_pairing('a is not limited by b');
  perform t.ok(true, 'another user is not affected by that cap');

  -- The relay's clean-up forgets old pairings.
  perform t.as_super();
  update public.pairings set expires_at = now() - interval '2 days' where device_name = 'Late';
  perform t.as_service();
  perform t.ok(public.purge_pairings() >= 1, 'the relay can purge pairings that ended long ago');
  perform t.as_user(a);
  perform t.throws('select public.purge_pairings()', '42501', 'a user cannot purge');
end $$;

rollback;
