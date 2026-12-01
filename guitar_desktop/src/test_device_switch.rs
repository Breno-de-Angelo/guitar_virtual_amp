use crossbeam::channel::bounded;
use std::thread;
use std::time::Duration;
use cpal::traits::HostTrait;
use guitar_core::backend::capture::{start_audio_processing, switch_input_device};
use guitar_core::shared::config::GLOBAL_CONFIG;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Teste de Troca de Dispositivo CLI (Headless) ===");

    let (audio_tx, audio_rx) = bounded(1024);

    println!("Iniciando processamento de áudio padrão...");
    let setup = start_audio_processing(audio_tx)?;
    println!("Stream inicial iniciado. Dispositivos ativos:");
    
    let host = cpal::default_host();
    let default_input = host.default_input_device().map(|d| d.to_string()).unwrap_or_default();
    println!("  - Entrada Inicial: {}", default_input);

    // Canal receptor de áudio em background para evitar buffer cheio
    thread::spawn(move || {
        while audio_rx.recv().is_ok() {
            // Apenas descarta as amostras recebidas
        }
    });

    thread::sleep(Duration::from_secs(2));

    println!("Buscando dispositivos de entrada disponíveis...");
    let devices = host.input_devices()?;
    let mut usb_device_name = None;

    for dev in devices {
        let name = dev.to_string();
        println!("  -> Detectado: {}", name);
        if name.contains("USB") || name.contains("USB2.0") {
            usb_device_name = Some(name);
        }
    }

    let requested = std::env::args().nth(1); // Optional exact input name for repeatable diagnostics.
    let target_device_name = match requested.or(usb_device_name) {
        Some(name) => {
            println!("Interface selecionada: '{}'", name);
            name
        }
        None => {
            println!("Nenhuma interface USB com 'USB' no nome encontrada. Usando o primeiro dispositivo alternativo...");
            let devs = host.input_devices()?;
            let alt = devs.into_iter()
                .map(|d| d.to_string())
                .find(|name| name != &default_input);
            match alt {
                Some(name) => name,
                None => {
                    println!("Nenhum dispositivo alternativo; testando a reabertura da entrada padrão.");
                    default_input
                }
            }
        }
    };

    println!("Iniciando processo de troca de dispositivo para: '{}'", target_device_name);

    println!("Parando o stream de entrada anterior...");
    drop(setup.input_stream);
    thread::sleep(Duration::from_millis(500));

    // Exercise the same negotiation and typed capture callbacks as a switch in the UI.
    let _new_stream = switch_input_device(&target_device_name, GLOBAL_CONFIG.buffer_size as u32, setup.input_tx)?;

    println!("Troca de dispositivo concluída com sucesso! Mantendo ativo por 3 segundos para testar...");
    thread::sleep(Duration::from_secs(3));
    println!("Teste finalizado com sucesso!");

    Ok(())
}
