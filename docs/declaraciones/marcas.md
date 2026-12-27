---
id: marcas
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/marcas
depende_de: [controlador, plataforma]
decisiones: [D-021, D-029, D-035]
errores: []
zonas_protegidas: []
---

# marcas

## Qué hace y qué promete
Lo que comparten los módulos de las marcas de portátiles. Un módulo da un `Equipo`
(sus partes, leer, ordenar, atender) y `controlador` arma el de la familia:
repone tras dormir lo último fijado (brillo, luces, perfil, límite de carga e interruptores, salvo los que el módulo marque como acciones), pasa los aparatos que un equipo publique,
olvida lo fijado cuando una tecla lo cambia y no arranca sin ninguna parte,
diciendo por qué. Trae además las lecturas de búferes y las conversiones comunes.

Da también el aparato o el equipo concedidos y los datos SMBIOS.

## Se toca libremente
Textos.

## No tocar sin revisar
El ventilador no se repone aquí: el servicio lo devuelve al firmware y lo vuelve a pedir.

## Dónde tener más cuidado
La clave de una parte es su posición: las partes solo se agregan al arrancar. Un interruptor que sea una acción tiene que decirlo en `se_repone`, o se repetirá al despertar.

## Pruebas
Ninguna.

## Lo que falta
- Nada de lo que se comparte aquí está comprobado: no se compiló.
