//! Controladores de almacenamiento: AHCI y otras SATA, IDE, NVMe con particularidades,
//! RAID y SAS por hardware, lectores de tarjetas SD y eMMC, UFS y disquetes. Los
//! usa el servicio `disco`, un disco por cada unidad que anuncien.
//!
//! Los que hacen falta para llegar al medio de arranque no pueden depender de un
//! firmware que esté en él: piden el suyo con `Firmware::leer_ya`.
//!
//! Aquí va su trait; todavía no tiene ninguno.
