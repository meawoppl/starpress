//! The real controller over USB.

use crate::link::{Transport, COMMAND_IN, COMMAND_OUT, DATA_IN, DATA_OUT};
use crate::Fault;
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Endpoint, MaybeFuture};
use std::time::Duration;

const PACKET: usize = 512;

pub struct Usb {
    data_out: Endpoint<Bulk, Out>,
    data_in: Endpoint<Bulk, In>,
    command_out: Endpoint<Bulk, Out>,
    command_in: Endpoint<Bulk, In>,
}

fn usb(e: impl std::fmt::Display) -> Fault {
    Fault::Usb(e.to_string())
}

impl Usb {
    pub fn open() -> Result<Self, Fault> {
        let mut found = nusb::list_devices().wait().map_err(usb)?.filter(|d| {
            (d.vendor_id(), d.product_id()) == (0x04b4, 0x1004)
                && d.product_string() == Some("SEA-LASER")
        });
        let device = found
            .next()
            .ok_or_else(|| usb("laser controller not found, is the machine on?"))?;
        if found.next().is_some() {
            return Err(usb("more than one laser controller"));
        }
        let interface = device
            .open()
            .wait()
            .map_err(usb)?
            .claim_interface(0)
            .wait()
            .map_err(usb)?;
        Ok(Self {
            data_out: interface.endpoint(DATA_OUT).map_err(usb)?,
            data_in: interface.endpoint(DATA_IN).map_err(usb)?,
            command_out: interface.endpoint(COMMAND_OUT).map_err(usb)?,
            command_in: interface.endpoint(COMMAND_IN).map_err(usb)?,
        })
    }
}

impl Transport for Usb {
    fn write(&mut self, endpoint: u8, data: &[u8], timeout: Duration) -> Result<(), Fault> {
        let out = match endpoint {
            DATA_OUT => &mut self.data_out,
            _ => &mut self.command_out,
        };
        let done = out.transfer_blocking(Buffer::from(data), timeout);
        match done.status {
            Ok(()) if done.actual_len == data.len() => Ok(()),
            Ok(()) => Err(usb("short write")),
            Err(TransferError::Cancelled) => Err(Fault::Timeout),
            Err(e) => Err(usb(e)),
        }
    }

    fn read(&mut self, endpoint: u8, timeout: Duration) -> Result<Vec<u8>, Fault> {
        let input = match endpoint {
            DATA_IN => &mut self.data_in,
            _ => &mut self.command_in,
        };
        let done = input.transfer_blocking(Buffer::new(PACKET), timeout);
        match done.status {
            Ok(()) => Ok(done.buffer[..done.actual_len].to_vec()),
            Err(TransferError::Cancelled) if done.actual_len == 0 => Err(Fault::Timeout),
            Err(e) => Err(usb(e)),
        }
    }
}
