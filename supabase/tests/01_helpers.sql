-- A tiny assertion library. A failed assertion raises, which stops the run (ON_ERROR_STOP).

create schema t;
grant usage on schema t to anon, authenticated, service_role;

create function t.ok(cond boolean, name text) returns void language plpgsql as $$
begin
  if cond is not true then
    raise exception 'not ok - %', name;
  end if;
  raise notice 'ok - %', name;
end $$;

create function t.is(actual anyelement, expected anyelement, name text) returns void
language plpgsql as $$
begin
  if actual is distinct from expected then
    raise exception 'not ok - %: got %, wanted %', name, actual, expected;
  end if;
  raise notice 'ok - %', name;
end $$;

-- The statement must fail, with this SQLSTATE when one is given.
create function t.throws(stmt text, state text, name text) returns void language plpgsql as $$
begin
  begin
    execute stmt;
  exception when others then
    if state is not null and sqlstate <> state then
      raise exception 'not ok - %: failed with % (%), wanted %', name, sqlstate, sqlerrm, state;
    end if;
    raise notice 'ok - %', name;
    return;
  end;
  raise exception 'not ok - %: it succeeded', name;
end $$;

-- Who is asking. Each is a transaction-local setting, undone by rollback.
create function t.as_user(uid uuid) returns void language plpgsql as $$
begin
  perform set_config('request.jwt.claim.sub', uid::text, true);
  execute 'set local role authenticated';
end $$;

create function t.as_anon() returns void language plpgsql as $$
begin
  perform set_config('request.jwt.claim.sub', '', true);
  execute 'set local role anon';
end $$;

create function t.as_service() returns void language plpgsql as $$
begin
  perform set_config('request.jwt.claim.sub', '', true);
  execute 'set local role service_role';
end $$;

create function t.as_super() returns void language plpgsql as $$
begin
  perform set_config('request.jwt.claim.sub', '', true);
  execute 'reset role';
end $$;

-- The roles must be able to call the helpers.
grant execute on all functions in schema t to anon, authenticated, service_role;
