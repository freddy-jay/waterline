begin;
select plan(1);
select is(public.courier_unlink_account(42), 0, 'no account, nothing unlinked');
select * from finish();
rollback;
