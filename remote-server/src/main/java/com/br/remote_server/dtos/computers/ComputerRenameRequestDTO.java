package com.br.remote_server.dtos.computers;

import jakarta.validation.constraints.NotBlank;
import jakarta.validation.constraints.Size;

public record ComputerRenameRequestDTO(
    @NotBlank @Size(max = 100) String nameComputer
) {
}
