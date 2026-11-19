use std::fs::File;
use std::io::BufReader;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("usage: mio-chunks ROOT_IMAGE CHUNK_LIST");
        return ExitCode::from(2);
    };
    let result = File::open(input)
        .map_err(anyhow::Error::from)
        .and_then(|f| mio_update::chunks::list(BufReader::with_capacity(1 << 20, f)))
        .and_then(|list| {
            std::fs::write(output, mio_update::chunks::encode(&list))?;
            Ok(list.len())
        });
    match result {
        Ok(count) => {
            println!("{count} chunks of {input} in {output}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mio-chunks: {e:#}");
            ExitCode::FAILURE
        }
    }
}
