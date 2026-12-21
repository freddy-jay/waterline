begin;
select plan(1);
select is((select count(*) from public.profiles), 0::bigint, 'empty');
select * from finish();
rollback;
