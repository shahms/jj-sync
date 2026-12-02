mod args;
mod jj;
mod refs;
mod revset;
mod sync;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = args::Args::parse();
    let jj = jj::Jj::new(args.global.to_args());
    let opts = sync::Options {
        follow_rewrites: args.follow_rewrites,
        restack_deleted: args.restack_deleted,
        catch_up: !args.no_catch_up,
        scope: args.explicit_scope(),
        fetch_args: args.fetch.to_args(),
        forced: args.force,
    };
    match sync::run(&jj, &opts) {
        Ok(()) => ExitCode::SUCCESS,
        // jj has already said why. Name the command, and keep its exit code.
        Err(err) => match err.downcast_ref::<jj::Failed>() {
            Some(failed) => {
                eprintln!("jj-sync: {failed}");
                let code = failed.status.code().unwrap_or(1);
                ExitCode::from(u8::try_from(code).unwrap_or(1))
            }
            None => {
                eprintln!("jj-sync: {err:#}");
                ExitCode::FAILURE
            }
        },
    }
}
